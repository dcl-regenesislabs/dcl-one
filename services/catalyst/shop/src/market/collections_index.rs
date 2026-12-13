//! The `collections` index on Polygon: the collection factories'
//! `ProxyCreated` logs and the events of every collection they created
//! (items added, rescued and edited, mints, global and item minters and
//! managers, approval, editability, completion, creatorship and ownership),
//! kept in `shop.collection_event` with the cursor advance and deleted past a
//! rewind. It is the native source `shop.collections` and `shop.items` are
//! to be folded from, in place of the collections subgraph; until that
//! projection exists the index only keeps the log, and its publication
//! (`folded_block`) says the log is complete to that block. The walk runs on
//! the node's Polygon chain, mainnet ([`POLYGON`]) or Amoy ([`AMOY`]).
//!
//! A window's address filter is fixed before its logs are read. A
//! collection created inside a window emits its `initialize` events right
//! after the factory's `ProxyCreated`, in the same transaction, so taking the
//! filter from the walked `ProxyCreated` logs would miss them. The filter
//! takes the factories' own lists instead (`collections(i)`, read by the gate
//! before each attempt into `shop.collection_hint`), a superset of what any
//! window can create; a window that walks a `ProxyCreated` of an address its
//! filter did not take fails before it commits, and the next attempt reads
//! the lists again. A hint is only a filter: a collection exists for the
//! index once its factory's `ProxyCreated` is walked.
//!
//! `initialize` sets the name, symbol, creator, approval and editability
//! without an event. They are read once per walked collection at the walk's
//! own cursor block, by the hash the walk stored for it
//! (`shop.collection_seed`, with that block), for the projection to take a
//! value from the last walked event that sets it, and from that read only
//! when no event does and the read is at or below the block it folds to. The
//! pass that walks a collection reads it before it publishes, and a fold
//! that would leave a walked collection without its read is not published:
//! the standing publication stays until a later pass has it. The gate reads
//! any still missing before each attempt.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use alloy_primitives::{Address, B256, Bytes, U256, hex};
use alloy_sol_types::{SolCall, SolEvent, SolValue, sol};
use anyhow::{Context, ensure};
use parking_lot::Mutex;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::casts::{self, RowCount};
use super::chain_walk::{self, ChainIndex, ChainNet, INDEXER_COLLECTIONS, LogGroup, Owner};
use crate::chain_index::curations;
use crate::chain_index::rpc::{BlockHeader, Rpc, RpcLog};

/// The collection factories on Polygon mainnet (`CollectionFactory` and
/// `CollectionFactoryV3` under `matic` in `evm/addresses.json`) with the
/// block the pinned collections subgraph starts each from
/// (`decentraland/collections-graph` `config/matic.json` at ab6c586).
pub const FACTORIES: [(&str, u64); 2] = [
    ("0xb549b2442b2bd0a53795bc5cdcbfe0caf7aca9f8", 15_202_000),
    ("0x3195e88ae10704b359764cb38e429d24f1c2f781", 28_121_692),
];

/// The first mainnet factory's start: a full history begins here.
pub const START_BLOCK: u64 = FACTORIES[0].1;

/// One Polygon chain's collection factories, in deployment order, each with
/// the block a full history of it starts at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Factories {
    chain: i64,
    contracts: &'static [(&'static str, u64)],
}

/// Polygon mainnet's [`FACTORIES`].
pub const POLYGON: Factories = Factories {
    chain: 137,
    contracts: &FACTORIES,
};

/// Amoy's single `CollectionFactoryV3` (`amoy` in `evm/addresses.json`),
/// from the same subgraph's `config/amoy.json` `address_factory_v3` and
/// `startBlock_factory_v3` (`decentraland/collections-graph` at ab6c586).
pub const AMOY: Factories = Factories {
    chain: 80_002,
    contracts: &[("0x802de0c509add2ee29de24de7225daaff4741c43", 5_763_249)],
};

impl Factories {
    /// The factories of the Polygon chain `chain_id`, or `None` for a chain
    /// that deploys none.
    pub fn for_chain(chain_id: i64) -> Option<Self> {
        [POLYGON, AMOY].into_iter().find(|f| f.chain == chain_id)
    }

    /// The first factory's start: a full history begins here.
    pub fn start_block(self) -> u64 {
        self.contracts[0].1
    }

    fn deployed(self, emitter: &str) -> bool {
        self.contracts.iter().any(|(f, _)| *f == emitter)
    }
}

/// List indexes one refresh reads at most: a size an endpoint misreports
/// costs a bounded read, and a fresh node fills its lists over several
/// attempts.
pub const HINT_READS_PER_REFRESH: usize = 1_000;

/// List indexes read and kept together.
pub const HINT_CHUNK: usize = 200;

/// The largest list size taken as an answer: no factory lists near this
/// many collections, so a larger one is a faulty endpoint's.
pub const MAX_LIST_SIZE: u32 = 1_000_000;

/// What one refresh of the factory lists did: the hints it added or made
/// final, the indexes below the finalized size it left for the next one,
/// and the provisional indexes past it the budget left unread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Refreshed {
    pub added: usize,
    pub remaining: usize,
    pub provisional_unread: usize,
}

/// The first key of the advisory lock (with the network's chain id) over the
/// gate's reads of the chain, the factory lists and the creation reads:
/// `read`. A rewind holds it exclusive, a write of those reads shared.
pub const READS_LOCK: i32 = 0x7265_6164;

/// Calls per JSON-RPC batch the gate sends (one HTTP request each).
pub const CALLS_PER_BATCH: usize = 100;

/// Collections whose creation state one gate (or one pass, before it
/// publishes) reads at most; the rest wait for the next attempt, so a fresh
/// node's first gates stay short.
pub const SEEDS_PER_GATE: usize = 500;

/// How long a pass's creation reads may take before its publication waits
/// for a later pass ([`CollectionsIndex::reading`]).
pub const CREATION_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Heights of final factory list rows one gate asks the endpoint for at
/// most ([`revalidate_reads`]); the rest wait for the next attempts, in turn.
pub const HEIGHTS_PER_GATE: usize = 100;

sol! {
    interface Factory {
        event ProxyCreated(address indexed _address, bytes32 _salt);
        function collectionsSize() external view returns (uint256);
        function collections(uint256 index) external view returns (address);
    }

    interface Collection {
        struct Item {
            string rarity;
            uint256 maxSupply;
            uint256 totalSupply;
            uint256 price;
            address beneficiary;
            string metadata;
            string contentHash;
        }
        event AddItem(uint256 indexed _itemId, Item _item);
        event RescueItem(uint256 indexed _itemId, string _contentHash, string _metadata);
        event UpdateItemData(uint256 indexed _itemId, uint256 _price, address _beneficiary, string _metadata);
        event Issue(address indexed _beneficiary, uint256 indexed _tokenId, uint256 indexed _itemId, uint256 _issuedId, address _caller);
        event SetGlobalMinter(address indexed _minter, bool _value);
        event SetGlobalManager(address indexed _manager, bool _value);
        event SetItemMinter(uint256 indexed _itemId, address indexed _minter, uint256 _value);
        event SetItemManager(uint256 indexed _itemId, address indexed _manager, bool _value);
        event SetApproved(bool _previousValue, bool _newValue);
        event SetEditable(bool _previousValue, bool _newValue);
        event Complete();
        event CreatorshipTransferred(address indexed _previousCreator, address indexed _newCreator);
        event OwnershipTransferred(address indexed previousOwner, address indexed newOwner);
        function name() external view returns (string);
        function symbol() external view returns (string);
        function creator() external view returns (address);
        function isApproved() external view returns (bool);
        function isEditable() external view returns (bool);
    }
}

pub const KIND_PROXY_CREATED: &str = "proxy_created";
pub const KIND_ADD_ITEM: &str = "add_item";
pub const KIND_RESCUE_ITEM: &str = "rescue_item";
pub const KIND_UPDATE_ITEM_DATA: &str = "update_item_data";
pub const KIND_ISSUE: &str = "issue";
pub const KIND_SET_GLOBAL_MINTER: &str = "set_global_minter";
pub const KIND_SET_GLOBAL_MANAGER: &str = "set_global_manager";
pub const KIND_SET_ITEM_MINTER: &str = "set_item_minter";
pub const KIND_SET_ITEM_MANAGER: &str = "set_item_manager";
pub const KIND_SET_APPROVED: &str = "set_approved";
pub const KIND_SET_EDITABLE: &str = "set_editable";
pub const KIND_COMPLETE: &str = "complete";
pub const KIND_CREATORSHIP_TRANSFERRED: &str = "creatorship_transferred";
pub const KIND_OWNERSHIP_TRANSFERRED: &str = "ownership_transferred";

/// The topics walked on every collection, in the event declaration order.
pub const COLLECTION_TOPICS: [B256; 13] = [
    Collection::AddItem::SIGNATURE_HASH,
    Collection::RescueItem::SIGNATURE_HASH,
    Collection::UpdateItemData::SIGNATURE_HASH,
    Collection::Issue::SIGNATURE_HASH,
    Collection::SetGlobalMinter::SIGNATURE_HASH,
    Collection::SetGlobalManager::SIGNATURE_HASH,
    Collection::SetItemMinter::SIGNATURE_HASH,
    Collection::SetItemManager::SIGNATURE_HASH,
    Collection::SetApproved::SIGNATURE_HASH,
    Collection::SetEditable::SIGNATURE_HASH,
    Collection::Complete::SIGNATURE_HASH,
    Collection::CreatorshipTransferred::SIGNATURE_HASH,
    Collection::OwnershipTransferred::SIGNATURE_HASH,
];

/// One row of `shop.collection_event`. `contract_address` is the collection
/// (for `proxy_created`, the one created). The other columns hold what each
/// kind carries and are NULL otherwise:
/// - `account`: the factory of a `proxy_created`; the minter or manager of
///   the four `set_*_minter`/`set_*_manager`; the new creator or owner of a
///   transfer; the caller of an `issue`.
/// - `previous_account`: the previous creator or owner of a transfer.
/// - `flag`: the value of `set_global_minter`, `set_global_manager` and
///   `set_item_manager`; the new value of `set_approved` and `set_editable`.
/// - `amount`: the price of `add_item` and `update_item_data`, the allowance
///   of `set_item_minter`, the issued id of an `issue`.
/// - `max_supply`, `rarity`: `add_item`'s; `beneficiary`: `add_item`'s and
///   `update_item_data`'s; `metadata`: `add_item`'s, `rescue_item`'s and
///   `update_item_data`'s; `content_hash`: `add_item`'s and `rescue_item`'s.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CollectionEvent {
    pub block_number: i64,
    pub log_index: i32,
    pub block_time: i64,
    pub kind: &'static str,
    pub contract_address: String,
    pub item_id: Option<String>,
    pub account: Option<String>,
    pub previous_account: Option<String>,
    pub flag: Option<bool>,
    pub amount: Option<String>,
    pub max_supply: Option<String>,
    pub rarity: Option<String>,
    pub beneficiary: Option<String>,
    pub metadata: Option<String>,
    pub content_hash: Option<String>,
    /// The log's transaction, lowercase: kept for the kinds a committee
    /// curation can be ([`curations::TX_KINDS`]).
    pub tx_hash: Option<String>,
}

pub(super) fn address(a: Address) -> String {
    format!("{a:#x}")
}

/// A string as Postgres `text` stores it: NUL removed (the contracts take
/// any bytes; `decode_raw_log` already read them as lossy UTF-8).
pub(super) fn text(s: String) -> String {
    if s.contains('\0') {
        s.replace('\0', "")
    } else {
        s
    }
}

/// One log as a row: `Ok(None)` for a topic the index does not walk, an
/// error for a log of a walked topic that does not decode (the factories'
/// collections share one ABI, so it is not data to skip).
pub fn decode_log(
    factories: Factories,
    log: &RpcLog,
    block_time: i64,
) -> anyhow::Result<Option<CollectionEvent>> {
    let (block, index) = chain_walk::log_position(log);
    ensure!(
        block >= 0 && block != i64::MAX && (0..=i64::from(i32::MAX)).contains(&index),
        "collections log without a valid position"
    );
    let index = i32::try_from(index).context("collections log without a valid position")?;
    let topics = log
        .topics
        .iter()
        .map(|t| t.parse::<B256>())
        .collect::<Result<Vec<_>, _>>()
        .context("collections log topic")?;
    let Some(topic0) = topics.first().copied() else {
        return Ok(None);
    };
    let data = hex::decode(log.data.trim_start_matches("0x")).context("collections log data")?;
    let emitter = log.address.to_ascii_lowercase();
    let tx_hash = log.transaction_hash.as_deref().map(str::to_ascii_lowercase);
    let base = |kind: &'static str| CollectionEvent {
        block_number: block,
        log_index: index,
        block_time,
        kind,
        contract_address: emitter.clone(),
        tx_hash: tx_hash.clone(),
        ..Default::default()
    };
    let decoded = |what: &'static str| {
        move |e: alloy_sol_types::Error| anyhow::anyhow!("{what} at block {block} log {index}: {e}")
    };
    let event = match topic0 {
        Factory::ProxyCreated::SIGNATURE_HASH => {
            ensure!(
                factories.deployed(&emitter),
                "ProxyCreated at block {block} log {index} from {emitter}, not a collection factory"
            );
            let e = Factory::ProxyCreated::decode_raw_log(topics, &data)
                .map_err(decoded("ProxyCreated"))?;
            CollectionEvent {
                contract_address: address(e._address),
                account: Some(emitter.clone()),
                ..base(KIND_PROXY_CREATED)
            }
        }
        Collection::AddItem::SIGNATURE_HASH => {
            let e =
                Collection::AddItem::decode_raw_log(topics, &data).map_err(decoded("AddItem"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                amount: Some(e._item.price.to_string()),
                max_supply: Some(e._item.maxSupply.to_string()),
                rarity: Some(text(e._item.rarity)),
                beneficiary: Some(address(e._item.beneficiary)),
                metadata: Some(text(e._item.metadata)),
                content_hash: Some(text(e._item.contentHash)),
                ..base(KIND_ADD_ITEM)
            }
        }
        Collection::RescueItem::SIGNATURE_HASH => {
            let e = Collection::RescueItem::decode_raw_log(topics, &data)
                .map_err(decoded("RescueItem"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                metadata: Some(text(e._metadata)),
                content_hash: Some(text(e._contentHash)),
                ..base(KIND_RESCUE_ITEM)
            }
        }
        Collection::UpdateItemData::SIGNATURE_HASH => {
            let e = Collection::UpdateItemData::decode_raw_log(topics, &data)
                .map_err(decoded("UpdateItemData"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                amount: Some(e._price.to_string()),
                beneficiary: Some(address(e._beneficiary)),
                metadata: Some(text(e._metadata)),
                ..base(KIND_UPDATE_ITEM_DATA)
            }
        }
        Collection::Issue::SIGNATURE_HASH => {
            let e = Collection::Issue::decode_raw_log(topics, &data).map_err(decoded("Issue"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                amount: Some(e._issuedId.to_string()),
                account: Some(address(e._caller)),
                ..base(KIND_ISSUE)
            }
        }
        Collection::SetGlobalMinter::SIGNATURE_HASH => {
            let e = Collection::SetGlobalMinter::decode_raw_log(topics, &data)
                .map_err(decoded("SetGlobalMinter"))?;
            CollectionEvent {
                account: Some(address(e._minter)),
                flag: Some(e._value),
                ..base(KIND_SET_GLOBAL_MINTER)
            }
        }
        Collection::SetGlobalManager::SIGNATURE_HASH => {
            let e = Collection::SetGlobalManager::decode_raw_log(topics, &data)
                .map_err(decoded("SetGlobalManager"))?;
            CollectionEvent {
                account: Some(address(e._manager)),
                flag: Some(e._value),
                ..base(KIND_SET_GLOBAL_MANAGER)
            }
        }
        Collection::SetItemMinter::SIGNATURE_HASH => {
            let e = Collection::SetItemMinter::decode_raw_log(topics, &data)
                .map_err(decoded("SetItemMinter"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                account: Some(address(e._minter)),
                amount: Some(e._value.to_string()),
                ..base(KIND_SET_ITEM_MINTER)
            }
        }
        Collection::SetItemManager::SIGNATURE_HASH => {
            let e = Collection::SetItemManager::decode_raw_log(topics, &data)
                .map_err(decoded("SetItemManager"))?;
            CollectionEvent {
                item_id: Some(e._itemId.to_string()),
                account: Some(address(e._manager)),
                flag: Some(e._value),
                ..base(KIND_SET_ITEM_MANAGER)
            }
        }
        Collection::SetApproved::SIGNATURE_HASH => {
            let e = Collection::SetApproved::decode_raw_log(topics, &data)
                .map_err(decoded("SetApproved"))?;
            CollectionEvent {
                flag: Some(e._newValue),
                ..base(KIND_SET_APPROVED)
            }
        }
        Collection::SetEditable::SIGNATURE_HASH => {
            let e = Collection::SetEditable::decode_raw_log(topics, &data)
                .map_err(decoded("SetEditable"))?;
            CollectionEvent {
                flag: Some(e._newValue),
                ..base(KIND_SET_EDITABLE)
            }
        }
        Collection::Complete::SIGNATURE_HASH => {
            Collection::Complete::decode_raw_log(topics, &data).map_err(decoded("Complete"))?;
            base(KIND_COMPLETE)
        }
        Collection::CreatorshipTransferred::SIGNATURE_HASH => {
            let e = Collection::CreatorshipTransferred::decode_raw_log(topics, &data)
                .map_err(decoded("CreatorshipTransferred"))?;
            CollectionEvent {
                account: Some(address(e._newCreator)),
                previous_account: Some(address(e._previousCreator)),
                ..base(KIND_CREATORSHIP_TRANSFERRED)
            }
        }
        Collection::OwnershipTransferred::SIGNATURE_HASH => {
            let e = Collection::OwnershipTransferred::decode_raw_log(topics, &data)
                .map_err(decoded("OwnershipTransferred"))?;
            CollectionEvent {
                account: Some(address(e.newOwner)),
                previous_account: Some(address(e.previousOwner)),
                ..base(KIND_OWNERSHIP_TRANSFERRED)
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(event))
}

/// Inserts `rows` (duplicates dropped); the rows written.
pub async fn insert_events(
    conn: &mut PgConnection,
    net: ChainNet,
    rows: &[CollectionEvent],
) -> anyhow::Result<usize> {
    let mut written = 0usize;
    for chunk in rows.chunks(1_000) {
        let inserted: Vec<(i64, i32)> = sqlx::query_as(
            "INSERT INTO shop.collection_event \
                 (network, block_number, log_index, block_time, kind, contract_address, item_id, account, \
                  previous_account, flag, amount, max_supply, rarity, beneficiary, metadata, content_hash) \
             SELECT $1, b, l, t, k, c, i::numeric, a, pa, f, am::numeric, ms::numeric, r, bn, m, h \
             FROM UNNEST($2::bigint[], $3::int[], $4::bigint[], $5::text[], $6::text[], $7::text[], $8::text[], \
                         $9::text[], $10::bool[], $11::text[], $12::text[], $13::text[], $14::text[], $15::text[], \
                         $16::text[]) \
                  AS u(b, l, t, k, c, i, a, pa, f, am, ms, r, bn, m, h) \
             ON CONFLICT (network, block_number, log_index) DO NOTHING \
             RETURNING block_number, log_index",
        )
        .bind(net.db_name())
        .bind(chain_walk::event_column(chunk, |r| r.block_number))
        .bind(chain_walk::event_column(chunk, |r| r.log_index))
        .bind(chain_walk::event_column(chunk, |r| r.block_time))
        .bind(chain_walk::event_column(chunk, |r| r.kind))
        .bind(chain_walk::event_column(chunk, |r| r.contract_address.as_str()))
        .bind(chain_walk::event_column(chunk, |r| r.item_id.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.account.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.previous_account.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.flag))
        .bind(chain_walk::event_column(chunk, |r| r.amount.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.max_supply.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.rarity.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.beneficiary.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.metadata.as_deref()))
        .bind(chain_walk::event_column(chunk, |r| r.content_hash.as_deref()))
        .fetch_all(&mut *conn)
        .await?;
        written += inserted.len();
        insert_txs(conn, net, chunk, &inserted.into_iter().collect()).await?;
    }
    Ok(written)
}

/// The rows of the curation-kind events this insert wrote (`inserted`, the
/// positions its event insert returned), unresolved for the gate
/// ([`resolve_curators_until`]), each with its log's transaction hash: the walked
/// branch's own evidence, the only one a row ever takes. An event the insert
/// found already stored (another write's) gets no row here, nor does a log
/// without a well-formed hash; its collection's curations stay unknown until
/// the collections walk reads it again. Polygon only: the subgraph's curations
/// are Polygon's.
async fn insert_txs(
    conn: &mut PgConnection,
    net: ChainNet,
    rows: &[CollectionEvent],
    inserted: &HashSet<(i64, i32)>,
) -> anyhow::Result<()> {
    if net != ChainNet::Matic {
        return Ok(());
    }
    let txs: Vec<(&CollectionEvent, &str)> = rows
        .iter()
        .filter(|r| {
            curations::TX_KINDS.contains(&r.kind)
                && inserted.contains(&(r.block_number, r.log_index))
        })
        .filter_map(|r| Some((r, r.tx_hash.as_deref().filter(|h| is_tx_hash(h))?)))
        .collect();
    if txs.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash) \
         SELECT $1, b, l, h FROM UNNEST($2::bigint[], $3::int[], $4::text[]) AS u(b, l, h) \
         ON CONFLICT (network, block_number, log_index) DO NOTHING",
    )
    .bind(net.db_name())
    .bind(txs.iter().map(|(r, _)| r.block_number).collect::<Vec<_>>())
    .bind(txs.iter().map(|(r, _)| r.log_index).collect::<Vec<_>>())
    .bind(txs.iter().map(|(_, h)| *h).collect::<Vec<_>>())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(super) fn is_tx_hash(h: &str) -> bool {
    h.len() == 66
        && h.starts_with("0x")
        && h[2..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A collection the filter may take and the factory that listed it (`None`
/// for a walked one with no hint).
pub type Known = (String, Option<String>);

/// The Polygon walk. `addresses` keeps, per pass, the hinted and walked
/// collections; `filter` the collections the current window's groups took,
/// for its `write` to check.
pub struct CollectionsIndex {
    factories: Factories,
    addresses: Mutex<Option<Vec<Known>>>,
    filter: Mutex<HashSet<String>>,
    /// Whether its publication projects the log into `shop.collections`
    /// and `shop.items` (a process that runs no collections mirror);
    /// otherwise it keeps the log alone.
    project: bool,
    /// Where a projecting pass takes the creation reads of what it walked
    /// before it publishes; without it only the gate reads them.
    reads: Option<CreationReads>,
}

/// The endpoint a pass takes its creation reads from, and how long it waits
/// for them.
struct CreationReads {
    http: crate::http::Outbound,
    url: String,
    timeout: std::time::Duration,
}

impl Default for CollectionsIndex {
    fn default() -> Self {
        Self::on(POLYGON, false)
    }
}

impl CollectionsIndex {
    /// The mainnet walk keeping the log alone.
    pub fn new() -> Self {
        Self::default()
    }

    /// The walk over `factories`' chain, projecting the log into the
    /// catalogue when `project`.
    pub fn on(factories: Factories, project: bool) -> Self {
        Self {
            factories,
            addresses: Mutex::default(),
            filter: Mutex::default(),
            project,
            reads: None,
        }
    }

    /// The walk, each projecting pass taking the creation reads of the
    /// collections it walked from `url` before it publishes, within
    /// [`CREATION_READ_TIMEOUT`] ([`ChainIndex::fold`]).
    pub fn reading(mut self, http: crate::http::Outbound, url: String) -> Self {
        self.reads = Some(CreationReads {
            http,
            url,
            timeout: CREATION_READ_TIMEOUT,
        });
        self
    }

    /// [`CollectionsIndex::reading`]'s reads, waited for `timeout` at most.
    #[cfg(test)]
    fn reading_within(mut self, timeout: std::time::Duration) -> Self {
        if let Some(reads) = &mut self.reads {
            reads.timeout = timeout;
        }
        self
    }

    /// The hinted and walked collections, read once per pass.
    async fn load(&self, pool: &PgPool) -> anyhow::Result<Vec<Known>> {
        if let Some(known) = self.addresses.lock().clone() {
            return Ok(known);
        }
        let known: Vec<Known> = sqlx::query_as(
            "SELECT address, factory FROM shop.collection_hint WHERE network = $1 \
             UNION \
             SELECT e.contract_address, NULL FROM shop.collection_event e \
             WHERE e.network = $1 AND e.kind = 'proxy_created' \
               AND NOT EXISTS (SELECT 1 FROM shop.collection_hint h WHERE h.network = $1 AND h.address = e.contract_address)",
        )
        .bind(ChainNet::Matic.db_name())
        .fetch_all(pool)
        .await?;
        *self.addresses.lock() = Some(known.clone());
        Ok(known)
    }

    fn reset(&self) {
        *self.addresses.lock() = None;
        self.filter.lock().clear();
    }
}

/// The groups of window `[_, to]` over `known` (address, factory): each
/// factory deployed by `to` with `ProxyCreated`, and every collection of
/// those factories (and every walked one) with the collection topics.
pub fn groups_for(
    factories: Factories,
    to: u64,
    known: &[Known],
) -> (Vec<LogGroup>, HashSet<String>) {
    let live: Vec<&str> = factories
        .contracts
        .iter()
        .filter(|(_, from)| *from <= to)
        .map(|(f, _)| *f)
        .collect();
    let mut collections: Vec<String> = known
        .iter()
        .filter(|(_, factory)| factory.as_deref().is_none_or(|f| live.contains(&f)))
        .map(|(a, _)| a.clone())
        .collect();
    collections.sort();
    collections.dedup();
    let filter: HashSet<String> = collections.iter().cloned().collect();
    let topics: Vec<String> = COLLECTION_TOPICS
        .iter()
        .map(|t| format!("{t:#x}"))
        .collect();
    let mut groups = vec![LogGroup {
        addresses: live.iter().map(|f| f.to_string()).collect(),
        topics: json!([[format!("{:#x}", Factory::ProxyCreated::SIGNATURE_HASH)]]),
    }];
    if !collections.is_empty() {
        groups.push(LogGroup {
            addresses: collections,
            topics: json!([topics]),
        });
    }
    (groups, filter)
}

#[async_trait::async_trait]
impl ChainIndex for CollectionsIndex {
    fn indexer(&self) -> &'static str {
        INDEXER_COLLECTIONS
    }

    fn net(&self) -> ChainNet {
        ChainNet::Matic
    }

    fn chain_id(&self) -> i64 {
        self.factories.chain
    }

    fn start_block(&self) -> u64 {
        self.factories.start_block()
    }

    fn abandon(&self) {
        self.reset();
    }

    fn begin_pass(&self) {
        self.reset();
    }

    async fn groups(
        &self,
        pool: &PgPool,
        _from: u64,
        to: u64,
        _anchor: (u64, i64),
    ) -> anyhow::Result<Vec<LogGroup>> {
        let known = self.load(pool).await?;
        let (groups, filter) = groups_for(self.factories, to, &known);
        *self.filter.lock() = filter;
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
            let time = times
                .get(&block)
                .copied()
                .with_context(|| format!("collections: no block time for block {block}"))?;
            if let Some(row) = decode_log(self.factories, log, time)? {
                rows.push(row);
            }
        }
        {
            let filter = self.filter.lock();
            if let Some(missed) = rows
                .iter()
                .find(|r| r.kind == KIND_PROXY_CREATED && !filter.contains(&r.contract_address))
            {
                anyhow::bail!(
                    "collections matic: block {} created {}, which this window's filter did not take; \
                     the next attempt reads the factory lists again",
                    missed.block_number,
                    missed.contract_address
                );
            }
        }
        insert_events(conn, ChainNet::Matic, &rows).await
    }

    /// Deletes the log past `to` and the creation reads taken past it, makes
    /// the factory list rows read past it provisional again (a branch the
    /// chain may have left), raises the walk's epoch and clears the
    /// projection's block. An operator's rebuild runs it from the start. It
    /// holds the reads lock exclusive first, so a read written while it runs
    /// is undone by it, and one taken before it is refused after it
    /// ([`ReadsToken`]).
    async fn rewind(&self, conn: &mut PgConnection, to: i64) -> anyhow::Result<()> {
        sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
            .bind(READS_LOCK)
            .bind(ChainNet::Matic.chain_id_i32())
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM shop.collection_event WHERE network = $1 AND block_number > $2")
            .bind(ChainNet::Matic.db_name())
            .bind(to)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM shop.collection_seed WHERE network = $1 AND read_block > $2")
            .bind(ChainNet::Matic.db_name())
            .bind(to)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "UPDATE shop.collection_hint SET finalized = false, read_block = NULL, read_hash = NULL, \
                    verified = false \
             WHERE network = $1 AND finalized AND (read_block IS NULL OR read_block > $2)",
        )
        .bind(ChainNet::Matic.db_name())
        .bind(to)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO shop.collection_walk (network, epoch) VALUES ($1, 1) \
             ON CONFLICT (network) DO UPDATE SET epoch = shop.collection_walk.epoch + 1",
        )
        .bind(ChainNet::Matic.db_name())
        .execute(&mut *conn)
        .await?;
        super::collections_projection::invalidate(conn, ChainNet::Matic).await?;
        self.reset();
        Ok(())
    }

    /// The log is the fold: the catalogue is projected from it when the
    /// fold is published ([`ChainIndex::publish`]). A projecting pass first
    /// takes the creation reads of the collections walked since the standing
    /// publication, at the block it reached ([`read_seeds`] with
    /// [`Unread::SincePublication`]), within the reads' timeout, so the
    /// publication finds them. A read that fails or times out is logged and
    /// fails nothing: the publication waits for it.
    async fn fold(
        &self,
        pool: &PgPool,
        _since: Option<i64>,
        upto: i64,
        _owner: &Owner,
    ) -> anyhow::Result<bool> {
        let Some(reads) = self.reads.as_ref().filter(|_| self.project) else {
            return Ok(true);
        };
        let cost = crate::chain_index::rpc::RpcCost::new(
            INDEXER_COLLECTIONS,
            self.net().db_name(),
            "seeds",
        );
        let rpc = Rpc::at(&reads.http, &reads.url).with_cost(&cost);
        let read = read_seeds(pool, &rpc, Unread::SincePublication);
        match tokio::time::timeout(reads.timeout, read).await {
            Ok(Ok(0)) => {}
            Ok(Ok(seeded)) => tracing::info!(
                upto,
                seeded,
                "collections matic: creation state read before the publication"
            ),
            Ok(Err(e)) => tracing::warn!(
                upto,
                error = %format!("{e:#}"),
                "collections matic: reading creation state before the publication failed; the publication waits for a later pass"
            ),
            Err(_) => tracing::warn!(
                upto,
                timeout_ms = casts::millis(reads.timeout),
                "collections matic: reading creation state before the publication timed out; the publication waits for a later pass"
            ),
        }
        Ok(true)
    }

    /// Projects the log into the catalogue when this process owns it
    /// ([`super::collections_projection::project_in`]), in the transaction
    /// that publishes the fold at `upto`: a reader's snapshot sees the rows,
    /// the block they stand at and the publication together, so the
    /// projection and the publication never disagree. A projection that
    /// leaves a walked collection waiting for its creation read is not
    /// published: its transaction rolls back and the standing publication,
    /// whose catalogue is complete, keeps serving.
    async fn publish(&self, conn: &mut PgConnection, upto: i64) -> anyhow::Result<Option<String>> {
        if !self.project {
            return Ok(None);
        }
        let out = super::collections_projection::project_in(
            conn,
            ChainNet::Matic,
            self.factories.chain,
            upto,
        )
        .await?;
        if out.waiting > 0 {
            return Ok(Some(format!(
                "{} walked matic collections wait for their creation read",
                out.waiting
            )));
        }
        tracing::info!(
            upto,
            rebuilt = out.rebuilt,
            collections = out.collections,
            replayed = out.replayed,
            "collections matic: projected"
        );
        Ok(None)
    }
}

/// The block parameter of a read of the state at the block whose hash is
/// `hash` (EIP-1898): what is read and the hash it is stored with are one
/// block's, and the read is refused once that block is not canonical.
pub fn at_block(hash: &str) -> Value {
    json!({ "blockHash": hash, "requireCanonical": true })
}

/// What one `eth_call` answered: the bytes it returned, `None` when it
/// returned nothing or reverted (no contract at the block), or the JSON-RPC
/// error code of any other refusal (`-1` for an answer that never came).
pub type Answer = Result<Option<Vec<u8>>, i64>;

fn answer_of(envelope: &Value) -> Answer {
    if let Some(result) = envelope.get("result") {
        return Ok(result
            .as_str()
            .and_then(|s| hex::decode(s.trim_start_matches("0x")).ok())
            .filter(|b| !b.is_empty()));
    }
    let error = envelope.get("error");
    let code = error.and_then(|e| e.get("code")).and_then(Value::as_i64);
    let reverted = code == Some(3)
        || error
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .is_some_and(|m| m.to_ascii_lowercase().contains("revert"));
    if reverted {
        Ok(None)
    } else {
        Err(code.unwrap_or(-1))
    }
}

/// The answers of `calls` (to, data) at `block`, in their order, sent as
/// [`rpc_envelopes`] sends them. A call the endpoint answers with an error,
/// inside a batch answered whole, keeps its code.
pub async fn eth_calls(
    rpc: &Rpc<'_>,
    calls: &[(String, Vec<u8>)],
    block: &Value,
) -> anyhow::Result<Vec<Answer>> {
    let requests: Vec<(&str, Value)> = calls
        .iter()
        .map(|(to, data)| {
            (
                "eth_call",
                json!([{ "to": to, "data": format!("0x{}", hex::encode(data)) }, block]),
            )
        })
        .collect();
    Ok(rpc_envelopes(rpc, &requests)
        .await?
        .iter()
        .map(answer_of)
        .collect())
}

/// The envelopes of `requests` (method, params), in their order, in
/// JSON-RPC batches of at most [`CALLS_PER_BATCH`]. A batch the endpoint
/// refuses (a transport error, a status, or an answer that lacks some of its
/// requests, as geth answers a batch past its limit) is halved and sent
/// again; a single request it refuses as a batch is sent as a plain request,
/// whose failure fails the read. A batch answered with no element at all (an
/// endpoint that does not take batches) is sent request by request.
pub async fn rpc_envelopes(
    rpc: &Rpc<'_>,
    requests: &[(&str, Value)],
) -> anyhow::Result<Vec<Value>> {
    let mut out: Vec<Value> = vec![Value::Null; requests.len()];
    let mut todo: Vec<(usize, usize)> = (0..requests.len())
        .step_by(CALLS_PER_BATCH)
        .map(|start| (start, CALLS_PER_BATCH.min(requests.len() - start)))
        .rev()
        .collect();
    let single = |i: usize| {
        let (method, params) = &requests[i];
        async move {
            rpc.call(method, params.clone())
                .await
                .map_err(|e| anyhow::anyhow!("{method}: {e}"))
        }
    };
    while let Some((start, len)) = todo.pop() {
        let body: Vec<Value> = (start..start + len)
            .map(|i| {
                let (method, params) = &requests[i];
                json!({ "jsonrpc": "2.0", "id": i, "method": method, "params": params })
            })
            .collect();
        let refused = match rpc.batch(&body).await {
            Ok(answers) if answers.is_empty() => {
                for (i, slot) in out.iter_mut().enumerate().skip(start).take(len) {
                    *slot = single(i).await?;
                }
                false
            }
            Ok(answers) => {
                let mut got: Vec<Option<Value>> = vec![None; len];
                for answer in answers {
                    let Some(id) = answer.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    let id = casts::to_usize(id);
                    if (start..start + len).contains(&id) {
                        got[id - start] = Some(answer);
                    }
                }
                // A batch an endpoint answers in part was refused whole: a
                // batch past geth's limit is answered by one -32600 error
                // with the first request's id.
                if got.iter().all(Option::is_some) {
                    for (i, answer) in (start..).zip(got) {
                        out[i] = answer.expect("checked above");
                    }
                    false
                } else {
                    true
                }
            }
            Err(_) => true,
        };
        if refused && len > 1 {
            let half = len / 2;
            todo.push((start + half, len - half));
            todo.push((start, half));
        } else if refused {
            out[start] = single(start).await?;
        }
    }
    Ok(out)
}

/// The JSON-RPC error codes among `answers`, for a log line: how many, and
/// the first.
fn refusals(answers: &[Answer]) -> Option<(usize, i64)> {
    let mut codes = answers.iter().filter_map(|a| a.as_ref().err());
    let first = *codes.next()?;
    Some((1 + codes.count(), first))
}

/// Reads the factories' lists into `shop.collection_hint`. Every index the
/// list holds at the finalized block `finalized` is read there once, by its
/// hash ([`at_block`]), a row read at a finalized block being final and
/// keeping that height and hash; the indexes past it are read at
/// the latest block at every refresh until the finalized block reaches
/// them, so the filter already takes a collection the walk can reach before
/// it is final. A provisional address a reorg replaced stays a hint the
/// filter takes in vain; the address read at the finalized block is added
/// beside it. Once each list is final up to the finalized block, a refresh
/// costs the four `collectionsSize()` reads.
///
/// At most [`HINT_READS_PER_REFRESH`] indexes are read in one refresh, in
/// chunks kept as soon as they are read: first the indexes below the
/// finalized sizes of both lists that have no final row (`remaining`
/// counts the ones left), then, with what is left of it, the provisional
/// ones (`provisional_unread` counts the ones left). A size past
/// [`MAX_LIST_SIZE`] fails the refresh before anything is read, and the
/// indexes still to read are found from the stored rows, so a refresh's
/// work is bounded by the table and the budget whatever an endpoint
/// answers. An index without an answer (none, a refusal, or not an address)
/// fails the refresh, so no attempt walks on a list it could not read whole.
pub async fn refresh_hints(
    factories: Factories,
    pool: &PgPool,
    rpc: &Rpc<'_>,
    finalized: &BlockHeader,
) -> anyhow::Result<Refreshed> {
    let net = ChainNet::Matic;
    let token = reads_token(pool, net).await?;
    let final_block = i64::try_from(finalized.number).context("finalized block out of range")?;
    let final_hash = finalized.hash.clone();
    let at_final = at_block(&finalized.hash);
    let latest = json!("latest");
    let size_calls: Vec<(String, Vec<u8>)> = factories
        .contracts
        .iter()
        .map(|(f, _)| (f.to_string(), Factory::collectionsSizeCall {}.abi_encode()))
        .collect();
    let size = |answer: Answer, factory: &str| -> anyhow::Result<u32> {
        let size = answer
            .ok()
            .flatten()
            .and_then(|b| U256::abi_decode(&b).ok())
            .with_context(|| format!("{factory}.collectionsSize() did not answer"))?;
        u32::try_from(size)
            .ok()
            .filter(|s| *s <= MAX_LIST_SIZE)
            .with_context(|| {
                format!("{factory}.collectionsSize() answered {size}, past {MAX_LIST_SIZE}")
            })
    };
    let final_sizes = eth_calls(rpc, &size_calls, &at_final).await?;
    let latest_sizes = eth_calls(rpc, &size_calls, &latest).await?;
    let mut lists = Vec::new();
    for (((factory, _), final_size), latest_size) in factories
        .contracts
        .iter()
        .zip(final_sizes)
        .zip(latest_sizes)
    {
        lists.push((
            *factory,
            size(final_size, factory)?,
            size(latest_size, factory)?,
        ));
    }
    let mut out = Refreshed::default();
    let mut unread = Vec::new();
    let mut budget = HINT_READS_PER_REFRESH;
    // The indexes below each finalized size without a final row, every
    // list's before any provisional read.
    let mut finals_to_read = Vec::new();
    for (factory, final_size, _) in &lists {
        let have: HashSet<i32> = sqlx::query_scalar(
            "SELECT idx FROM shop.collection_hint \
             WHERE network = $1 AND factory = $2 AND finalized AND idx < $3",
        )
        .bind(net.db_name())
        .bind(factory)
        .bind(casts::to_i32(*final_size)?)
        .fetch_all(pool)
        .await?
        .into_iter()
        .collect();
        let holes = (*final_size as usize).saturating_sub(have.len());
        let mut indexes = Vec::new();
        let mut i = 0u32;
        while i < *final_size && indexes.len() < budget.min(holes) {
            // `final_size` fits an `integer`, so every index below it does.
            let Ok(index) = i32::try_from(i) else { break };
            if !have.contains(&index) {
                indexes.push(index);
            }
            i += 1;
        }
        budget -= indexes.len();
        out.remaining += holes - indexes.len();
        finals_to_read.push((*factory, indexes));
    }
    let mut provisional_to_read = Vec::new();
    for (factory, final_size, latest_size) in &lists {
        let indexes: Vec<i32> = (*final_size..*latest_size)
            .take(budget)
            .map_while(|i| i32::try_from(i).ok())
            .collect();
        budget -= indexes.len();
        out.provisional_unread +=
            (*latest_size).saturating_sub(*final_size) as usize - indexes.len();
        provisional_to_read.push((*factory, indexes));
    }
    for (reads, block, finalized) in [
        (finals_to_read, &at_final, true),
        (provisional_to_read, &latest, false),
    ] {
        for (factory, indexes) in reads {
            // Each chunk is kept as soon as it is read: an error later in
            // the refresh loses none of it.
            for chunk in indexes.chunks(HINT_CHUNK) {
                let calls: Vec<(String, Vec<u8>)> = chunk
                    .iter()
                    .map(|i| {
                        // Indexes come from `u32` sizes, so they are non-negative.
                        let index = U256::from(i.unsigned_abs());
                        (
                            factory.to_string(),
                            Factory::collectionsCall { index }.abi_encode(),
                        )
                    })
                    .collect();
                let answers = eth_calls(rpc, &calls, block).await?;
                if let Some((count, first)) = refusals(&answers) {
                    tracing::warn!(
                        count,
                        first_code = first,
                        factory,
                        "collections matic: factory list reads refused"
                    );
                }
                let mut idxs = Vec::new();
                let mut addrs = Vec::new();
                for (i, answer) in chunk.iter().zip(answers) {
                    match answer
                        .ok()
                        .flatten()
                        .and_then(|b| Address::abi_decode(&b).ok())
                        .filter(|a| !a.is_zero())
                    {
                        Some(a) => {
                            idxs.push(*i);
                            addrs.push(address(a));
                        }
                        None => unread.push(format!("{factory}[{i}]")),
                    }
                }
                // Under the reads lock, and only while the walk has not
                // rewound since the reads began: a rewind makes the rows it
                // finds read past it provisional, and a chunk read before
                // it must not finalize them again.
                let mut tx = pool.begin().await?;
                sqlx::query("SELECT pg_advisory_xact_lock_shared($1, $2)")
                    .bind(READS_LOCK)
                    .bind(net.chain_id_i32())
                    .execute(&mut *tx)
                    .await?;
                anyhow::ensure!(
                    reads_token(&mut *tx, net).await? == token,
                    "the walk rewound while the factory lists were read; the next attempt reads them again"
                );
                out.added += sqlx::query(
                    "INSERT INTO shop.collection_hint \
                         (network, factory, idx, address, finalized, read_block, read_hash) \
                     SELECT $1, $2, i, a, $5, $6, $7 FROM UNNEST($3::int[], $4::text[]) AS u(i, a) \
                     ON CONFLICT (network, address) DO UPDATE \
                     SET finalized = true, factory = EXCLUDED.factory, idx = EXCLUDED.idx, \
                         read_block = EXCLUDED.read_block, read_hash = EXCLUDED.read_hash, verified = false \
                     WHERE EXCLUDED.finalized AND NOT shop.collection_hint.finalized",
                )
                .bind(net.db_name())
                .bind(factory)
                .bind(&idxs)
                .bind(&addrs)
                .bind(finalized)
                .bind(finalized.then_some(final_block))
                .bind(finalized.then_some(final_hash.as_str()))
                .execute(&mut *tx)
                .await?
                .rows_usize();
                tx.commit().await?;
            }
        }
    }
    if let Some(first) = unread.first() {
        anyhow::bail!(
            "{} factory list indexes did not answer (first {first}); {} hints kept",
            unread.len(),
            out.added
        );
    }
    Ok(out)
}

/// What `initialize` set without an event, as one read at `read_block`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seed {
    pub contract_address: String,
    pub name: String,
    pub symbol: String,
    pub creator: String,
    pub is_approved: bool,
    pub is_editable: bool,
    pub read_block: i64,
}

/// The five answers of one collection, or `None` when any is missing (a
/// contract not yet deployed at the block, or a refused call).
pub fn seed_of(contract: &str, answers: &[Answer], read_block: u64) -> Option<Seed> {
    let [name, symbol, creator, approved, editable] = answers else {
        return None;
    };
    let bytes = |a: &Answer| a.as_ref().ok()?.clone();
    let string = |a: &Answer| {
        Bytes::abi_decode(&bytes(a)?)
            .ok()
            .map(|s| text(String::from_utf8_lossy(&s).into_owned()))
    };
    Some(Seed {
        contract_address: contract.to_string(),
        name: string(name)?,
        symbol: string(symbol)?,
        creator: address(Address::abi_decode(&bytes(creator)?).ok()?),
        is_approved: bool::abi_decode(&bytes(approved)?).ok()?,
        is_editable: bool::abi_decode(&bytes(editable)?).ok()?,
        read_block: i64::try_from(read_block).ok()?,
    })
}

/// The walk as [`read_seeds`] reads it, in one snapshot: its owner
/// generation and epoch (the [`ReadsToken`]), its cursor block and that
/// block's hash, and its published fold.
type WalkReads = (i64, i64, i64, Option<String>, Option<i64>);

/// Which walked collections [`read_seeds`] takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    /// Every one without a proven read: the gate's, before each attempt.
    All,
    /// Those walked past the standing publication (every one when there is
    /// none): a pass's, before it publishes. A range of the primary key, so
    /// it costs what was walked since that publication, not every
    /// collection ever walked.
    SincePublication,
}

/// Reads the creation state of up to [`SEEDS_PER_GATE`] walked collections
/// without a proven one (those `which` names), oldest first, at the walk's
/// own cursor block, named by the hash the walk stored for it
/// ([`at_block`]), into `shop.collection_seed`. The cursor and the walk's
/// [`ReadsToken`] are read in one snapshot and the write is fenced by that
/// token, so every read is of the walked branch and is written proven
/// (`verified`); a rewind below it deletes it in the cursor's own
/// transaction. No header proves anything here: the hash is the walk's. An
/// endpoint that no longer holds that block canonical, or does not serve its
/// state, refuses the read, and the collection waits for the next attempt.
/// Returns the reads written.
///
/// The gate takes no part in the walk's ownership and needs none. The token
/// is the walk's as stored, not this process's generation, so a process whose
/// walk another one took passes the same check. What it writes is fixed by
/// the block hash it read under that token, not by anything it remembers: the
/// reads are the same whichever process makes them, and a proven row is never
/// replaced.
pub async fn read_seeds(pool: &PgPool, rpc: &Rpc<'_>, which: Unread) -> anyhow::Result<usize> {
    let net = ChainNet::Matic;
    let walk: Option<WalkReads> = sqlx::query_as(
        "SELECT c.owner_generation, COALESCE(w.epoch, 0), c.last_block, c.last_block_hash, c.folded_block \
         FROM shop.chain_cursor c LEFT JOIN shop.collection_walk w ON w.network = c.network \
         WHERE c.indexer = $1 AND c.network = $2",
    )
    .bind(INDEXER_COLLECTIONS)
    .bind(net.db_name())
    .fetch_optional(pool)
    .await?;
    let Some((generation, epoch, walked, Some(hash), published)) = walk else {
        return Ok(0);
    };
    let Ok(at) = u64::try_from(walked) else {
        return Ok(0);
    };
    let past = published.filter(|_| which == Unread::SincePublication);
    let pending: Vec<String> = match past {
        None => sqlx::query_scalar(
            "SELECT e.contract_address FROM shop.collection_event e \
             WHERE e.network = $1 AND e.kind = 'proxy_created' AND e.block_number <= $2 \
               AND NOT EXISTS (SELECT 1 FROM shop.collection_seed s \
                               WHERE s.network = $1 AND s.contract_address = e.contract_address AND s.verified) \
             ORDER BY e.block_number, e.log_index LIMIT $3",
        )
        .bind(net.db_name())
        .bind(walked)
        .bind(casts::len_i64(SEEDS_PER_GATE))
        .fetch_all(pool)
        .await?,
        // The range names no `kind`, so none of the events' partial indexes
        // fits it and the primary key is its only index, for the generic
        // plan too: it reads the blocks walked since the publication,
        // nothing older.
        Some(past) => sqlx::query_scalar(
            "WITH walked AS MATERIALIZED ( \
                 SELECT kind, contract_address, block_number, log_index FROM shop.collection_event \
                 WHERE network = $1 AND block_number > $2 AND block_number <= $3 \
             ) \
             SELECT w.contract_address FROM walked w \
             WHERE w.kind = 'proxy_created' \
               AND NOT EXISTS (SELECT 1 FROM shop.collection_seed s \
                               WHERE s.network = $1 AND s.contract_address = w.contract_address AND s.verified) \
             ORDER BY w.block_number, w.log_index LIMIT $4",
        )
        .bind(net.db_name())
        .bind(past)
        .bind(walked)
        .bind(casts::len_i64(SEEDS_PER_GATE))
        .fetch_all(pool)
        .await?,
    };
    if pending.is_empty() {
        return Ok(0);
    }
    let selectors: [Vec<u8>; 5] = [
        Collection::nameCall {}.abi_encode(),
        Collection::symbolCall {}.abi_encode(),
        Collection::creatorCall {}.abi_encode(),
        Collection::isApprovedCall {}.abi_encode(),
        Collection::isEditableCall {}.abi_encode(),
    ];
    let calls: Vec<(String, Vec<u8>)> = pending
        .iter()
        .flat_map(|c| selectors.iter().map(move |s| (c.clone(), s.clone())))
        .collect();
    let answers = eth_calls(rpc, &calls, &at_block(&hash)).await?;
    if let Some((count, first)) = refusals(&answers) {
        tracing::warn!(
            count,
            first_code = first,
            "collections matic: creation reads refused; they are read again later"
        );
    }
    let seeds: Vec<Seed> = pending
        .iter()
        .zip(answers.chunks(selectors.len()))
        .filter_map(|(c, a)| seed_of(c, a, at))
        .collect();
    write_seeds(pool, net, &seeds, &hash, Some((generation, epoch))).await
}

/// What a write of the gate's reads checks has not moved since the reads
/// began: the walk's owner generation and its epoch (`shop.collection_walk`,
/// raised by every rewind and rebuild); `None` before the walk has a cursor.
pub type ReadsToken = Option<(i64, i64)>;

/// The walk's [`ReadsToken`] now.
pub async fn reads_token<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    net: ChainNet,
) -> sqlx::Result<ReadsToken> {
    sqlx::query_as(
        "SELECT c.owner_generation, COALESCE(w.epoch, 0) FROM shop.chain_cursor c \
         LEFT JOIN shop.collection_walk w ON w.network = c.network \
         WHERE c.indexer = $1 AND c.network = $2",
    )
    .bind(INDEXER_COLLECTIONS)
    .bind(net.db_name())
    .fetch_optional(executor)
    .await
}

/// Writes `seeds`, read at the walk's cursor block `read_hash` since `token`
/// was taken, as proven (`verified`): a collection's first proven read
/// stands, and one replaces a row written before reads were proven. Under
/// the reads lock, shared, it writes nothing when a rewind, a rebuild or a
/// new owner moved the walk since `token`: that block may no longer be the
/// walked branch's.
pub async fn write_seeds(
    pool: &PgPool,
    net: ChainNet,
    seeds: &[Seed],
    read_hash: &str,
    token: ReadsToken,
) -> anyhow::Result<usize> {
    if seeds.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1, $2)")
        .bind(READS_LOCK)
        .bind(net.chain_id_i32())
        .execute(&mut *tx)
        .await?;
    if reads_token(&mut *tx, net).await? != token {
        tracing::info!(
            network = net.db_name(),
            "collections: the walk moved while the creation reads were taken; they are read again"
        );
        return Ok(0);
    }
    let written = sqlx::query(
        "INSERT INTO shop.collection_seed \
             (network, contract_address, name, symbol, creator, is_approved, is_editable, read_block, read_hash, verified) \
         SELECT $1, c, n, s, cr, a, e, b, $9, true \
         FROM UNNEST($2::text[], $3::text[], $4::text[], $5::text[], $6::bool[], $7::bool[], $8::bigint[]) \
              AS u(c, n, s, cr, a, e, b) \
         ON CONFLICT (network, contract_address) DO UPDATE \
         SET name = EXCLUDED.name, symbol = EXCLUDED.symbol, creator = EXCLUDED.creator, \
             is_approved = EXCLUDED.is_approved, is_editable = EXCLUDED.is_editable, \
             read_block = EXCLUDED.read_block, read_hash = EXCLUDED.read_hash, verified = true, \
             read_at = EXCLUDED.read_at \
         WHERE NOT shop.collection_seed.verified",
    )
    .bind(net.db_name())
    .bind(seeds.iter().map(|s| s.contract_address.as_str()).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.name.as_str()).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.symbol.as_str()).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.creator.as_str()).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.is_approved).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.is_editable).collect::<Vec<_>>())
    .bind(seeds.iter().map(|s| s.read_block).collect::<Vec<_>>())
    .bind(read_hash)
    .execute(&mut *tx)
    .await?
    .rows_usize();
    tx.commit().await?;
    Ok(written)
}

/// The hashes of the blocks at `heights`, each checked to be that block's:
/// in JSON-RPC batches, then one request each for what a batch did not
/// answer whole, or for all of them when the endpoint refuses batches. A
/// height the endpoint does not serve fails the read.
async fn block_hashes(rpc: &Rpc<'_>, heights: &[u64]) -> anyhow::Result<HashMap<u64, String>> {
    let hash_like = |h: &str| {
        h.len() == 66 && h.starts_with("0x") && h[2..].bytes().all(|c| c.is_ascii_hexdigit())
    };
    let mut out = HashMap::new();
    if let Ok((headers, _)) = rpc.block_headers(heights).await {
        for (number, header) in headers {
            if header.number == number && hash_like(&header.hash) {
                out.insert(number, header.hash);
            }
        }
    }
    for number in heights {
        if !out.contains_key(number) {
            let header = rpc
                .block_header(*number)
                .await
                .map_err(|e| anyhow::anyhow!("block header {number}: {e}"))?;
            out.insert(*number, header.hash);
        }
    }
    Ok(out)
}

// A legacy hint can take its creation height. A recorded read also needs
// the full walk to cover its read height and the creation to precede it.
// Batch the requested groups, then update through the same eligibility index.
// The statement-local map names the exact heap row we judged. A concurrently
// replaced hint is checked on a later pass.
const DECIDE_FACTORY_HINTS: &str = "
WITH walk AS MATERIALIZED (
    SELECT last_block FROM shop.chain_cursor WHERE network=$1 AND indexer=$2 AND full_history LIMIT 1
), pending AS MATERIALIZED (
    SELECT h.ctid AS tid, h.factory, h.idx, h.address, h.read_hash, h.read_block
    FROM shop.collection_hint h WHERE h.network=$1 AND h.finalized IS TRUE AND h.verified IS FALSE
      AND shop.collection_hint_proof_height(h.read_hash, h.read_block)
          <= COALESCE((SELECT last_block::numeric FROM walk), '-Infinity'::numeric)
), factories AS (
    SELECT factory, array_agg((idx/32)::bigint) AS groups FROM pending
    WHERE EXISTS (TABLE walk) GROUP BY factory
), slots AS MATERIALIZED (
    SELECT s.* FROM factories f CROSS JOIN LATERAL (
        SELECT s.slot_group, s.addresses, s.blocks, s.factory FROM shop.collection_factory_slots s
        WHERE s.network=$1 AND s.factory=f.factory AND s.slot_group=ANY(f.groups) OFFSET 0
    ) s
), proofs AS MATERIALIZED (
    SELECT jsonb_object_agg(h.tid::text, s.blocks[h.idx%32+1]) AS by_tid
    FROM pending h LEFT JOIN slots s ON s.factory=h.factory AND s.slot_group=h.idx/32
        AND s.addresses[h.idx%32+1]=h.address
        AND (h.read_hash IS NULL OR h.read_block IS NULL OR s.blocks[h.idx%32+1]<=h.read_block)
), decided AS (
    UPDATE shop.collection_hint h SET (verified, finalized, read_block, read_hash) = (
        SELECT created IS NOT NULL, created IS NOT NULL,
               CASE WHEN created IS NULL THEN NULL WHEN h.read_hash IS NULL OR h.read_block IS NULL
                    THEN created ELSE h.read_block END,
               CASE WHEN created IS NOT NULL THEN h.read_hash END
        FROM (SELECT (p.by_tid->>h.ctid::text)::bigint AS created OFFSET 0) proof
    ) FROM proofs p WHERE h.network=$1 AND h.finalized IS TRUE AND h.verified IS FALSE
      AND shop.collection_hint_proof_height(h.read_hash, h.read_block)
          <= COALESCE((SELECT last_block::numeric FROM walk), '-Infinity'::numeric)
      AND p.by_tid ? h.ctid::text
    RETURNING h.finalized
)
SELECT count(*) FROM decided WHERE NOT finalized";

/// Checks the final factory list rows against the chain. Each keeps the
/// height and hash of the finalized block it was read at ([`at_block`]);
/// until it is `verified`:
/// - one with no hash (written before hashes were kept, by an index
///   already published) is proven by the walk's log when the walk has its
///   full history and holds its exact slot (its height becomes that
///   creation's block); otherwise it is undone without a read: it becomes
///   provisional again, to be read again;
/// - at or below the walk's cursor, on a walk with its full history, the
///   walk's own log decides, slot by slot: a factory's list grows only by
///   the push after each `ProxyCreated` it emits, so slot i is its i-th
///   walked `ProxyCreated`. That `ProxyCreated` naming the row's address, at
///   or before that height, proves the row (`verified`; from then a rewind
///   below it undoes it). Anything else (another address in that slot, or
///   none yet) means the walked branch does not hold it there, and the row is
///   undone, to be read again into the slot the walk has it in;
/// - otherwise (ahead of the walk, or on a walk without its full history,
///   whose log lacks the older collections) the endpoint's hash at that
///   height is asked. Another hash undoes the row; the same one leaves it as
///   it is. A header never proves a row: two replies may come from two
///   branches.
///
/// At most `max_heights` heights are asked, in turn from where the last
/// check stopped (`shop.collection_walk.checked_through`), so every height
/// is asked within a few attempts. A header the endpoint does not serve
/// fails the call. The writes hold the reads lock exclusive, raise the
/// walk's epoch when a row is undone (so a read in flight from a left
/// branch is not written either), and are dropped when a rewind or a new
/// owner moved the walk since the check began. The creation reads need no
/// check: [`read_seeds`] takes them at the walk's own block.
///
/// Returns the rows undone.
pub async fn revalidate_reads(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    max_heights: usize,
) -> anyhow::Result<usize> {
    let net = ChainNet::Matic;
    let token = reads_token(pool, net).await?;
    let walked: Option<i64> = sqlx::query_scalar(
        "SELECT last_block FROM shop.chain_cursor WHERE indexer = $1 AND network = $2 AND full_history",
    )
    .bind(INDEXER_COLLECTIONS)
    .bind(net.db_name())
    .fetch_optional(pool)
    .await?;
    // The heights the walk's log does not decide.
    let heights: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT read_block FROM shop.collection_hint \
         WHERE network = $1 AND finalized IS TRUE AND verified IS FALSE \
           AND shop.collection_hint_proof_height(read_hash, read_block) > $2::bigint::numeric \
         ORDER BY read_block",
    )
    .bind(net.db_name())
    .bind(walked.unwrap_or(-1).max(-1))
    .fetch_all(pool)
    .await?;
    let through: Option<i64> =
        sqlx::query_scalar("SELECT checked_through FROM shop.collection_walk WHERE network = $1")
            .bind(net.db_name())
            .fetch_optional(pool)
            .await?
            .flatten();
    let from = through.unwrap_or(-1);
    let turn: Vec<i64> = heights
        .iter()
        .filter(|h| **h > from)
        .chain(heights.iter().filter(|h| **h <= from))
        .take(max_heights)
        .copied()
        .collect();
    let next_through = (heights.len() > turn.len())
        .then(|| turn.last().copied())
        .flatten();
    let mut left = Vec::new();
    if !turn.is_empty() {
        let ask = turn
            .iter()
            .map(|h| casts::to_u64(*h))
            .collect::<Result<Vec<u64>, _>>()?;
        let hashes = block_hashes(rpc, &ask).await?;
        let stored: Vec<(i64, String)> = sqlx::query_as(
            "SELECT DISTINCT read_block, read_hash FROM shop.collection_hint \
             WHERE network = $1 AND finalized IS TRUE AND verified IS FALSE \
               AND shop.collection_hint_proof_height(read_hash, read_block) = ANY(($2::bigint[])::numeric[])",
        )
        .bind(net.db_name())
        .bind(&turn)
        .fetch_all(pool)
        .await?;
        left = stored
            .into_iter()
            .filter(|(block, hash)| {
                u64::try_from(*block).ok().and_then(|b| hashes.get(&b)) != Some(hash)
            })
            .collect();
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1, $2)")
        .bind(READS_LOCK)
        .bind(net.chain_id_i32())
        .execute(&mut *tx)
        .await?;
    if reads_token(&mut *tx, net).await? != token {
        tracing::info!(
            network = net.db_name(),
            "collections: the walk moved while the lists were checked; the next attempt checks them again"
        );
        return Ok(0);
    }
    let demoted: i64 = sqlx::query_scalar(DECIDE_FACTORY_HINTS)
        .bind(net.db_name())
        .bind(INDEXER_COLLECTIONS)
        .fetch_one(&mut *tx)
        .await?;
    let mut undone = usize::try_from(demoted)?;
    for (block, hash) in &left {
        undone += sqlx::query(
            "UPDATE shop.collection_hint h SET finalized = false, read_block = NULL, read_hash = NULL, verified = false \
             WHERE h.network = $1 AND h.finalized IS TRUE AND h.verified IS FALSE \
               AND shop.collection_hint_proof_height(h.read_hash, h.read_block) = $2::bigint::numeric AND h.read_hash = $3",
        )
        .bind(net.db_name())
        .bind(block)
        .bind(hash)
        .execute(&mut *tx)
        .await?
        .rows_usize();
    }
    sqlx::query(
        "INSERT INTO shop.collection_walk (network, epoch, checked_through) VALUES ($1, $2, $3) \
         ON CONFLICT (network) DO UPDATE \
         SET epoch = shop.collection_walk.epoch + $2, checked_through = EXCLUDED.checked_through",
    )
    .bind(net.db_name())
    .bind(i64::from(undone > 0))
    .bind(next_through)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(undone)
}

/// The gate before each attempt: the endpoint must serve `factories`' chain
/// (what it
/// reads is kept until a rewind or rebuild past it, or until the chain leaves
/// the branch it was read on: [`revalidate_reads`], which runs first and
/// fails the attempt if it cannot check); then the factories' lists at
/// Polygon's finalized block, read once (a failure fails the attempt: a
/// filter without the newest collections would fail the windows that walk
/// them); then the creation reads of the walked collections at the walk's
/// own block ([`read_seeds`]; a failure is only logged: the walk does not
/// need them, and a projecting pass takes the reads of what it walked
/// itself before it publishes, publishing only once every walked collection
/// has its read).
/// While the lists are not read whole up to the
/// finalized sizes (a fresh node's take several attempts), the attempt
/// waits for the next interval; provisional indexes past them never hold
/// it back (a window that walks a collection the filter lacks still fails).
pub async fn gate(
    factories: Factories,
    pool: &PgPool,
    rpc: &Rpc<'_>,
    graph: Option<super::curation_attestation::Graph<'_>>,
) -> anyhow::Result<Option<String>> {
    super::ensure_chain(&chain_walk::RpcSource::new(*rpc), factories.chain)
        .await
        .context("collections matic: the endpoint's chain")?;
    let finalized = rpc
        .finalized_header()
        .await
        .context("collections matic: the finalized block")?;
    let undone = revalidate_reads(pool, rpc, HEIGHTS_PER_GATE)
        .await
        .context("collections matic: checking the reads ahead of the walk")?;
    if undone > 0 {
        tracing::warn!(
            undone,
            "collections matic: reads of a branch the chain left are read again"
        );
    }
    let hinted = refresh_hints(factories, pool, rpc, &finalized)
        .await
        .context("collections matic: reading the factory lists")?;
    if hinted.added > 0 {
        tracing::info!(
            hinted = hinted.added,
            "collections matic: new collections in the factory lists"
        );
    }
    if hinted.provisional_unread > 0 {
        tracing::warn!(
            unread = hinted.provisional_unread,
            "collections matic: provisional factory list indexes left for the next refresh"
        );
    }
    if hinted.remaining > 0 {
        return Ok(Some(format!(
            "collections matic: {} factory list indexes still to read",
            hinted.remaining
        )));
    }
    match read_seeds(pool, rpc, Unread::All).await {
        Ok(0) => {}
        Ok(seeded) => tracing::info!(seeded, "collections matic: creation state read"),
        Err(e) => {
            tracing::warn!(error = %format!("{e:#}"), "collections matic: reading creation state failed; the next attempt retries")
        }
    }
    match super::curation_attestation::attest(pool, rpc, graph, finalized.number).await {
        Ok(done) if done == super::curation_attestation::Attested::default() => {}
        Ok(done) => tracing::info!(
            pages = done.pages,
            confirmed = done.confirmed,
            negatives = done.negatives,
            disagreed = done.disagreed,
            "collections matic: pre-upgrade curation transactions repaired"
        ),
        Err(e) => tracing::warn!(
            error = %format!("{e:#}"),
            "collections matic: the curation repair failed; the next attempt retries"
        ),
    }
    // The check of curations resolved before the strict rule logs what it
    // did itself.
    let (rechecked, resolved) = curate(pool, rpc).await;
    if let Err(e) = rechecked {
        tracing::warn!(
            error = %format!("{e:#}"),
            "collections matic: checking curations resolved before the strict rule failed; the next attempt retries"
        );
    }
    match resolved {
        Ok(0) => {}
        Ok(resolved) => tracing::info!(resolved, "collections matic: curation transactions read"),
        Err(e) => tracing::warn!(
            error = %format!("{e:#}"),
            "collections matic: reading curation transactions failed; the next attempt retries"
        ),
    }
    Ok(None)
}

/// Due transactions the resolution picks per gate attempt, at most (the check
/// half as many positions): the unit of work, one read each, whatever its
/// number of events. Their other events, due or not, come with them for the
/// fence, up to [`rows_per_attempt`].
const TXS_PER_GATE: i64 = 200;

/// The rows an attempt holds at most, for its memory, for a `page` of due
/// transactions (or positions): twice the page. The rows the selection
/// picked fill it first, then their transactions' other due rows (one
/// another writer holds among them), then rows waiting their retry, so the
/// cut never drops a picked row for another; a transaction with more due
/// rows than this is taken alone, up to it, and the rest of its rows come in
/// a later attempt.
fn rows_per_attempt(page: i64) -> i64 {
    page.saturating_mul(2).max(1)
}

/// `rows` as groups of consecutive rows `same` puts together, in order.
fn groups<T>(rows: Vec<T>, same: impl Fn(&T, &T) -> bool) -> Vec<Vec<T>> {
    let mut groups: Vec<Vec<T>> = Vec::new();
    for row in rows {
        match groups.last_mut() {
            Some(at) if same(&at[0], &row) => at.push(row),
            _ => groups.push(vec![row]),
        }
    }
    groups
}

/// Transactions (the resolution) or positions (the check) read and saved
/// together, with all their rows: a chunk's reads are a few RPC requests (two
/// batches, or twenty plain requests on an endpoint without batches).
const TXS_PER_CHUNK: usize = 10;

/// The share of a gate attempt the resolution's reads may take: the walk is
/// never held longer for them.
const CURATION_BUDGET: std::time::Duration = std::time::Duration::from_secs(15);

/// A kept curation transaction's log as a row. Its topic is a curation
/// kind's ([`tx_kind_topic`]), never a factory's `ProxyCreated`, so the
/// chain's factories do not enter the decoding.
pub(super) fn decode_curation_log(
    log: &RpcLog,
    block_time: i64,
) -> anyhow::Result<Option<CollectionEvent>> {
    decode_log(POLYGON, log, block_time)
}

/// The topic of each kind whose transaction is kept ([`curations::TX_KINDS`]).
pub(super) fn tx_kind_topic(kind: &str) -> Option<String> {
    match kind {
        KIND_SET_APPROVED => Some(format!("{:#x}", Collection::SetApproved::SIGNATURE_HASH)),
        KIND_RESCUE_ITEM => Some(format!("{:#x}", Collection::RescueItem::SIGNATURE_HASH)),
        _ => None,
    }
}

/// A `0x`-prefixed hex quantity of `v`: digits only (`from_str_radix` would
/// take a sign).
pub(super) fn hex_field(v: &Value, key: &str) -> Option<i64> {
    let digits = v.get(key)?.as_str()?.strip_prefix("0x")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    i64::from_str_radix(digits, 16).ok()
}

/// An unresolved event: its position, collection and kind, the hash its
/// own log carried, its transaction's index in the block once a read found
/// it, and the row's version (`xmin`): a row written again since the read
/// (its event removed and walked anew) is another row.
struct Pending {
    block: i64,
    log_index: i32,
    collection: String,
    kind: &'static str,
    tx_hash: String,
    tx_index: Option<i32>,
    version: String,
    /// Its retry is still ahead: taken with a due event of its transaction,
    /// it is settled by their read, but a failed read leaves its retry state
    /// alone.
    waiting: bool,
}

/// What one attempt learned of a pending event.
#[derive(Clone, Debug, PartialEq)]
enum Outcome {
    /// Its transaction, read and settled by the strict rule
    /// ([`curations::committee_call`]): its index in the block and the
    /// curator, `None` for a proven call of no committee function.
    Read(i32, Option<String>),
    /// Its transaction's index in the block, found; the transaction itself
    /// was not read before the deadline.
    Placed(i32),
    /// A request it needed failed or timed out, or the chain's answer did
    /// not settle it (the index, when found in this attempt's logs), and why.
    Failed(Option<i32>, Unsettled),
    /// The index it kept from an earlier attempt gave another transaction,
    /// or none (a `null` answer): forgotten, so the next attempt finds it
    /// again in the logs. A request that failed, or an answer not
    /// well-formed, says nothing of the position and keeps it.
    Mislaid(Unsettled),
    /// Not asked before the deadline.
    Untried,
}

/// Why a read settled no curation event: the row's `reason`, a closed set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unsettled {
    /// A committee call the rule names no curator for
    /// ([`curations::Committee::Undecodable`]).
    Undecodable,
    /// An answer not well-formed: no hash, or a sender or input that is not
    /// hex of the right shape.
    Malformed,
    /// Its position holds another transaction.
    OtherTx,
    /// Its position holds no transaction, or its block's logs hold no log
    /// of it.
    NoTx,
    /// The request failed or timed out.
    Rpc,
}

impl Unsettled {
    pub(super) const ALL: [Unsettled; 5] = [
        Self::Undecodable,
        Self::Malformed,
        Self::OtherTx,
        Self::NoTx,
        Self::Rpc,
    ];

    /// The row's `reason`.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Undecodable => "undecodable",
            Self::Malformed => "malformed",
            Self::OtherTx => "other_tx",
            Self::NoTx => "no_tx",
            Self::Rpc => "rpc",
        }
    }
}

/// What a transaction read at an event's position says of the event with
/// hash `hash`.
#[derive(Clone, Debug, PartialEq)]
enum TxAnswer {
    /// Its own transaction: the strict rule's reading, `None` when its
    /// sender or input is not well-formed.
    Own(Option<curations::Committee>),
    /// Another transaction (another hash).
    Other,
    /// No transaction (`null`).
    Null,
    /// Not a transaction answer: no hash to compare, or one that is no
    /// transaction hash.
    Unreadable,
}

fn tx_answer(tx: &Value, hash: &str) -> TxAnswer {
    if tx.is_null() {
        return TxAnswer::Null;
    }
    let Some(answered) = tx
        .get("hash")
        .and_then(Value::as_str)
        .filter(|h| is_tx_hash(&h.to_ascii_lowercase()))
    else {
        return TxAnswer::Unreadable;
    };
    if !answered.eq_ignore_ascii_case(hash) {
        return TxAnswer::Other;
    }
    TxAnswer::Own(
        match (
            tx.get("from").and_then(Value::as_str),
            tx.get("input").and_then(Value::as_str),
        ) {
            (Some(from), Some(input)) => curations::committee_call(from, input),
            _ => None,
        },
    )
}

/// One reply of [`curation_envelopes`].
pub(super) enum Reply {
    /// The envelope's `result`, `null` included.
    Answer(Value),
    /// An envelope with neither an error nor a `result` member: no answer,
    /// and not the endpoint's failure either.
    Malformed,
    Failed,
    Untried,
}

fn reply_of(envelope: &Value) -> Reply {
    // An `"error": null` beside a result is no error.
    if envelope.get("error").is_some_and(|e| !e.is_null()) {
        Reply::Failed
    } else {
        envelope
            .get("result")
            .cloned()
            .map_or(Reply::Malformed, Reply::Answer)
    }
}

/// What this process learned of endpoints and arrays, by address: those
/// that answered an array with none of its requests (a 2xx body that is not
/// the array, or an array of none of them) and have answered no plain
/// request since (`pending`, whichever call that comes in), and those that
/// then did (`refusing`): they refuse arrays, they are not down, and they
/// get plain requests only. An array answered, in whole or in part, or a
/// plain request that fails, clears a pending refusal, and one with no plain
/// answer within [`REFUSAL_PENDING_FOR`] expires; a failed array (a transport
/// error, an error status, a timeout) is no refusal.
struct ArrayRefusals {
    /// When each refusal was seen, on Tokio's clock, the one [`time_left`] reads.
    pending: BTreeMap<String, tokio::time::Instant>,
    refusing: BTreeSet<String>,
}

static ARRAY_REFUSALS: std::sync::Mutex<ArrayRefusals> = std::sync::Mutex::new(ArrayRefusals {
    pending: BTreeMap::new(),
    refusing: BTreeSet::new(),
});

/// How long a refusal stays pending: a plain answer later than this, after
/// one refused array, says nothing about arrays.
#[cfg(not(test))]
const REFUSAL_PENDING_FOR: std::time::Duration = std::time::Duration::from_secs(600);
#[cfg(test)]
const REFUSAL_PENDING_FOR: std::time::Duration = std::time::Duration::from_secs(2);

/// `f` over what this process learned of arrays; `None` should a panic
/// have poisoned it, when nothing is learned or used.
fn array_refusals<T>(f: impl FnOnce(&mut ArrayRefusals) -> T) -> Option<T> {
    ARRAY_REFUSALS
        .lock()
        .ok()
        .map(|mut learned| f(&mut learned))
}

/// The same clock that enforces the gate and RPC timeouts.
fn time_left(deadline: std::time::Instant) -> std::time::Duration {
    tokio::time::Instant::from_std(deadline).saturating_duration_since(tokio::time::Instant::now())
}

/// `requests` as one batch; when the endpoint refuses it, times out, or
/// answers it in part or with nothing (an endpoint without batches), one
/// plain request each, in order, for those it did not answer. A single
/// request goes plain at once: a batch of one would cost an endpoint without
/// batches a second round trip. Every send waits at most `cap`, and none
/// starts at or past `deadline`. A request answered with an error or timed
/// out is `Failed`, on its own: the others keep their answers. One never
/// sent, or cut short by the deadline rather than by `cap`, is `Untried`.
/// There is no halving: a stalled request costs one `cap` in the batch and
/// one on its own. An endpoint that answered none of an array, or failed
/// it, and then answers a plain request, in this call or a later one,
/// refuses arrays: for the rest of the process it gets plain requests only
/// ([`ArrayRefusals`]), so the refusal costs one round trip, not one a
/// round.
pub(super) async fn curation_envelopes(
    rpc: &Rpc<'_>,
    requests: &[(&str, Value)],
    deadline: std::time::Instant,
    cap: std::time::Duration,
) -> Vec<Reply> {
    let mut out: Vec<Reply> = requests.iter().map(|_| Reply::Untried).collect();
    let left = || time_left(deadline);
    if requests.is_empty() || left().is_zero() {
        return out;
    }
    let url = rpc.url();
    let refusing = array_refusals(|learned| learned.refusing.contains(url)).unwrap_or(false);
    if requests.len() > 1 && !refusing {
        let body: Vec<Value> = requests
            .iter()
            .enumerate()
            .map(|(i, (method, params))| json!({ "jsonrpc": "2.0", "id": i, "method": method, "params": params }))
            .collect();
        let wait = left().min(cap);
        let batch = tokio::time::timeout(wait, rpc.batch(&body)).await;
        if batch.is_err() && wait < cap {
            // The deadline, not the endpoint, cut it short.
            return out;
        }
        // A failed array (a transport error, an error status) or one cut at
        // the cap is down or slow, not refusing: nothing is learned from it.
        if let Ok(Ok(answers)) = batch {
            let mut got: Vec<Option<&Value>> = vec![None; requests.len()];
            for answer in &answers {
                if let Some(id) = answer.get("id").and_then(Value::as_u64)
                    && let Some(slot) = got.get_mut(casts::to_usize(id))
                {
                    *slot = Some(answer);
                }
            }
            if got.iter().all(Option::is_none) {
                array_refusals(|learned| {
                    learned
                        .pending
                        .insert(url.to_string(), tokio::time::Instant::now())
                });
            } else {
                array_refusals(|learned| learned.pending.remove(url));
            }
            if got.iter().all(Option::is_some) {
                return got.into_iter().flatten().map(reply_of).collect();
            }
            // Answered in part: keep those, send only the rest one by one.
            for (slot, answer) in out.iter_mut().zip(&got) {
                if let Some(answer) = answer {
                    *slot = reply_of(answer);
                }
            }
        }
    }
    for (slot, (method, params)) in out.iter_mut().zip(requests) {
        if !matches!(slot, Reply::Untried) {
            continue;
        }
        let wait = left().min(cap);
        if wait.is_zero() {
            break;
        }
        *slot = match tokio::time::timeout(wait, rpc.call(method, params.clone())).await {
            Ok(Ok(envelope)) => {
                // Answered plainly after refusing an array: it refuses
                // arrays; it is not down.
                array_refusals(|learned| {
                    if learned
                        .pending
                        .remove(url)
                        .is_some_and(|at| at.elapsed() < REFUSAL_PENDING_FOR)
                    {
                        learned.refusing.insert(url.to_string());
                    }
                });
                reply_of(&envelope)
            }
            Ok(Err(_)) => {
                array_refusals(|learned| learned.pending.remove(url));
                Reply::Failed
            }
            // Cut by the deadline rather than the cap: not the endpoint's
            // failure, so not the event's.
            Err(_) if wait < cap => Reply::Untried,
            Err(_) => {
                array_refusals(|learned| learned.pending.remove(url));
                Reply::Failed
            }
        };
    }
    out
}

/// [`resolve_curators_until`] with the whole [`CURATION_BUDGET`], for a test.
#[cfg(test)]
pub async fn resolve_curators(pool: &PgPool, rpc: &Rpc<'_>) -> anyhow::Result<usize> {
    resolve_curators_within(pool, rpc, TXS_PER_GATE, TXS_PER_CHUNK, CURATION_BUDGET).await
}

#[cfg(test)]
async fn resolve_curators_within(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    budget: std::time::Duration,
) -> anyhow::Result<usize> {
    let deadline = (tokio::time::Instant::now() + budget).into_std();
    resolve_curators_until(pool, rpc, page, chunk, deadline, budget / 3).await
}

/// Reads the transactions not resolved yet, `page` due transactions at most
/// ([`TXS_PER_GATE`] in the gate), the one with the least tried due event
/// first, then the oldest: each one's curator by the subgraph's rule, read
/// strictly ([`curations::committee_call`]).
///
/// - **Settled only when proven.** A committee call naming a curator
///   resolves the event with it; a well-formed transaction that calls no
///   committee function resolves it with a NULL curator. Either marks the
///   row `strict`. A committee call the rule names no curator for
///   (`undecodable`), or an answer that is not well-formed (`malformed`),
///   settles nothing: the event stays unresolved, so its collection reads
///   unknown, and is deferred on its own backoff with its `reason`, as a
///   failed read is.
/// - **The hash** is always the one the walk read with the event, from the
///   same log ([`insert_txs`]): the walked branch's own evidence. Nothing
///   here supplies a missing one.
/// - **The position.** A transaction is read by its index in its block
///   (`eth_getTransactionByBlockNumberAndIndex`), which an endpoint answers
///   from the block's data, without the transaction-hash index a pruned
///   node keeps only for recent blocks. The index comes from the block's
///   `eth_getLogs`: the log at the event's index, from its collection, of
///   its kind, with its hash. Once found it is kept, so a later attempt
///   reads only the transaction.
/// - **The answer** counts only when its hash is the event's own: a hash
///   names one transaction, so its sender and input are the curator's
///   evidence. Events at one position share its read, each checked against
///   its own hash. A kept index that gives another transaction, or none, is
///   forgotten, so the next attempt finds the event in the logs again.
/// - **The write** requires the row to be the version read and its hash
///   unchanged: a rewind or a replacement since the read leaves the event
///   unresolved, to be read again. The selection takes, with each
///   transaction picked, its other unresolved events in its block (due or
///   not), each with its version, up to [`rows_per_attempt`]: the events
///   picked first, so neither a held nor a waiting event pushes them out. A transaction's events stay together in a chunk: one read
///   serves them, each checked against its own log and hash and written
///   through its own fenced write. There is no other write: an event changed
///   since the selection gets nothing.
/// - **Fairness.** Each event has its own outcome ([`Outcome`]): only one
///   whose own request failed, timed out or was answered without it is
///   deferred ([`defer`]), so a stalled block or transaction never holds
///   the events read with it. An event taken while its retry is ahead keeps
///   its retry state when its transaction's read fails. A chunk whose save
///   fails has its due events deferred, and the next chunk runs.
/// - **Locks.** The selection skips a due event another writer holds
///   (`FOR UPDATE SKIP LOCKED`), so it never takes a transaction's slot while
///   it is held. Each save locks its rows first the same way: a row another
///   writer holds is skipped, never waited on, and read again by a later
///   attempt.
/// - **Time.** Transactions are read and saved [`TXS_PER_CHUNK`] at a time,
///   with all their events. No request starts in the last tenth of the window
///   to `deadline`, which is kept for the save, each waits `cap` at most
///   ([`curation_envelopes`]), and every transaction's lock and statement
///   waits end by `deadline`: what a chunk read is saved, an event not
///   reached is left as it was, and the step is cut at `deadline`.
async fn resolve_curators_until(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    deadline: std::time::Instant,
    cap: std::time::Duration,
) -> anyhow::Result<usize> {
    let mut resolved = 0;
    tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        resolve_share(pool, rpc, page, chunk, deadline, cap, &mut resolved),
    )
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("the resolution ran out of the gate's time")))?;
    Ok(resolved)
}

/// [`resolve_curators_until`]'s work, its count in `resolved` as each chunk
/// is saved.
async fn resolve_share(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    deadline: std::time::Instant,
    cap: std::time::Duration,
    resolved: &mut usize,
) -> anyhow::Result<()> {
    // The reads stop a tenth of the window before its end, so what they
    // read is saved within it.
    let window = time_left(deadline);
    let calls_end = deadline - window / 10;
    // The work: the due transactions, the one with the least tried, then the
    // oldest, due event first, `page` of them. A due event another writer
    // holds is not picked while it is held (`SKIP LOCKED`), so it never sits
    // at the head of the queue. Then, for the fence, every unresolved event
    // of those transactions in their blocks, each with its version, up to
    // the attempt's rows: the events picked first (`due`), then their
    // transactions' other due events (one held by another writer among
    // them), then those waiting their retry, so no other event pushes the
    // picked ones out. Each transaction's events come together, for its one
    // read.
    // The selection's row locks end with its transaction, committed at once,
    // so the saves after the reads find the rows free.
    let mut tx = bounded(pool, deadline, cap).await?;
    let rows = sqlx::query(
        "WITH due AS ( \
             SELECT block_number, log_index, tx_hash, attempts \
             FROM shop.collection_event_tx \
             WHERE network = $1 AND NOT resolved \
               AND (retry_after IS NULL OR retry_after <= timezone('UTC', now())) \
             ORDER BY attempts, block_number, log_index LIMIT $3 \
             FOR UPDATE SKIP LOCKED), \
         ranked AS ( \
             SELECT block_number, tx_hash, \
                    row_number() OVER (ORDER BY attempts, block_number, log_index) AS rank \
             FROM due), \
         txs AS ( \
             SELECT block_number, tx_hash, min(rank) AS rank FROM ranked \
             GROUP BY 1, 2 ORDER BY 3 LIMIT $2), \
         kept AS ( \
             SELECT x.block_number, x.log_index, x.tx_hash, x.tx_index, \
                    x.xmin::text AS version, e.kind, e.contract_address, t.rank, \
                    coalesce(x.retry_after > timezone('UTC', now()), false) AS waiting, \
                    count(*) OVER () AS total \
             FROM shop.collection_event_tx x \
             JOIN txs t ON t.block_number = x.block_number AND t.tx_hash = x.tx_hash \
             JOIN shop.collection_event e \
               ON e.network = x.network AND e.block_number = x.block_number \
              AND e.log_index = x.log_index \
             LEFT JOIN due d ON d.block_number = x.block_number AND d.log_index = x.log_index \
             WHERE x.network = $1 AND NOT x.resolved \
             ORDER BY d.log_index IS NULL, waiting, t.rank, x.log_index LIMIT $3) \
         SELECT block_number, log_index, tx_hash, tx_index, version, kind, contract_address, \
                waiting, total \
         FROM kept ORDER BY rank, waiting, log_index",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(page)
    .bind(rows_per_attempt(page))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let total: i64 = match rows.first() {
        Some(row) => {
            use sqlx::Row;
            row.try_get("total")?
        }
        None => 0,
    };
    let mut pending = Vec::with_capacity(rows.len());
    for row in &rows {
        use sqlx::Row;
        let kind: String = row.try_get("kind")?;
        let Some(kind) = curations::TX_KINDS.iter().copied().find(|k| *k == kind) else {
            continue;
        };
        pending.push(Pending {
            block: row.try_get("block_number")?,
            log_index: row.try_get("log_index")?,
            collection: row.try_get("contract_address")?,
            kind,
            tx_hash: row.try_get("tx_hash")?,
            tx_index: row.try_get("tx_index")?,
            version: row.try_get("version")?,
            waiting: row.try_get("waiting")?,
        });
    }
    // A transaction's events together, so they share its read.
    let left = casts::page(total).saturating_sub(rows.len());
    let txs = groups(pending, |a, b| a.block == b.block && a.tx_hash == b.tx_hash);
    if left > 0 {
        tracing::info!(
            left,
            "collections matic: curation events past the attempt's rows, left for a later attempt"
        );
    }
    let mut txs = txs.into_iter().peekable();
    while txs.peek().is_some() {
        if time_left(calls_end).is_zero() {
            break;
        }
        let rows: Vec<Pending> = txs.by_ref().take(chunk.max(1)).flatten().collect();
        let rows = rows.as_slice();
        let outcomes = read_chunk(rpc, rows, calls_end, cap).await;
        // A chunk whose save fails goes behind the others like any unread
        // event, and the next chunk still runs.
        match save_chunk(pool, rows, &outcomes, deadline, cap).await {
            Ok(saved) => *resolved += saved,
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    events = rows.len(),
                    "collections matic: saving a chunk of curation transactions failed"
                );
                // Its due events behind the others, if the time and their
                // locks allow; a row another writer holds waits for a later
                // attempt, and the next chunk runs.
                let due: Vec<&Pending> = rows.iter().filter(|p| !p.waiting).collect();
                if let Err(e) = defer(pool, &due, deadline, cap).await {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "collections matic: deferring a chunk of curation transactions failed"
                    );
                }
            }
        }
    }
    Ok(())
}

/// The index in its block of `p`'s transaction, from `log` if it is the
/// chain's log at `p`'s position: its collection, its kind and its hash.
fn index_in(p: &Pending, log: &Value) -> Option<i32> {
    let same = hex_field(log, "logIndex")? == i64::from(p.log_index)
        && log
            .get("address")?
            .as_str()?
            .eq_ignore_ascii_case(&p.collection)
        && Some(log.get("topics")?.get(0)?.as_str()?.to_ascii_lowercase()) == tx_kind_topic(p.kind)
        && log
            .get("transactionHash")?
            .as_str()?
            .eq_ignore_ascii_case(&p.tx_hash);
    if !same {
        return None;
    }
    i32::try_from(hex_field(log, "transactionIndex")?).ok()
}

/// Each of `rows`' outcomes ([`Outcome`]), from one `eth_getLogs` per block
/// for the rows whose index is not known yet, then one read per
/// transaction position, before `deadline`.
async fn read_chunk(
    rpc: &Rpc<'_>,
    rows: &[Pending],
    deadline: std::time::Instant,
    cap: std::time::Duration,
) -> Vec<Outcome> {
    let topics: Vec<String> = curations::TX_KINDS
        .iter()
        .filter_map(|k| tx_kind_topic(k))
        .collect();
    let mut unplaced: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for p in rows.iter().filter(|p| p.tx_index.is_none()) {
        unplaced
            .entry(p.block)
            .or_default()
            .insert(p.collection.clone());
    }
    let requests: Vec<(&str, Value)> = unplaced
        .iter()
        .map(|(block, addresses)| {
            let at = format!("0x{block:x}");
            (
                "eth_getLogs",
                json!([{ "fromBlock": at, "toBlock": at, "address": addresses, "topics": [topics] }]),
            )
        })
        .collect();
    let logs: HashMap<i64, Reply> = unplaced
        .keys()
        .copied()
        .zip(curation_envelopes(rpc, &requests, deadline, cap).await)
        .collect();
    let mut outcomes: Vec<Outcome> = rows
        .iter()
        .map(|p| match p.tx_index {
            Some(index) => Outcome::Placed(index),
            None => match logs.get(&p.block) {
                Some(Reply::Answer(Value::Array(logs))) => logs
                    .iter()
                    .find_map(|log| index_in(p, log))
                    .map_or(Outcome::Failed(None, Unsettled::NoTx), Outcome::Placed),
                Some(Reply::Untried) | None => Outcome::Untried,
                Some(Reply::Answer(_) | Reply::Malformed) => {
                    Outcome::Failed(None, Unsettled::Malformed)
                }
                Some(Reply::Failed) => Outcome::Failed(None, Unsettled::Rpc),
            },
        })
        .collect();
    let mut positions: BTreeSet<(i64, i32)> = BTreeSet::new();
    for (p, outcome) in rows.iter().zip(&outcomes) {
        if let Outcome::Placed(index) = outcome {
            positions.insert((p.block, *index));
        }
    }
    let requests: Vec<(&str, Value)> = positions
        .iter()
        .map(|(block, index)| {
            (
                "eth_getTransactionByBlockNumberAndIndex",
                json!([format!("0x{block:x}"), format!("0x{index:x}")]),
            )
        })
        .collect();
    let replies = curation_envelopes(rpc, &requests, deadline, cap).await;
    // What each position answered: the transaction's hash and curator, a
    // failure, or nothing yet. Shared by the rows at a position, but each
    // row takes it only if the hash is its own.
    let mut answered: HashMap<(i64, i32), Reply> = HashMap::new();
    for (position, reply) in positions.iter().zip(replies) {
        answered.insert(*position, reply);
    }
    for (p, outcome) in rows.iter().zip(outcomes.iter_mut()) {
        let Outcome::Placed(index) = *outcome else {
            continue;
        };
        let kept = p.tx_index.is_some();
        // The index to store when an attempt settles nothing: one just found
        // in the logs, unless the read contradicts it.
        let found = (!kept).then_some(index);
        *outcome = match answered.get(&(p.block, index)) {
            None | Some(Reply::Untried) => Outcome::Placed(index),
            Some(Reply::Answer(tx)) => match tx_answer(tx, &p.tx_hash) {
                // Only a proven reading settles it: a curator, or a call of
                // no committee function.
                TxAnswer::Own(Some(curations::Committee::NotCalled)) => Outcome::Read(index, None),
                TxAnswer::Own(Some(curations::Committee::Curator(curator))) => {
                    Outcome::Read(index, Some(curator))
                }
                // Its own transaction, so the position stands: it waits on
                // its backoff, unknown.
                TxAnswer::Own(Some(curations::Committee::Undecodable)) => {
                    Outcome::Failed(found, Unsettled::Undecodable)
                }
                TxAnswer::Own(None) => Outcome::Failed(found, Unsettled::Malformed),
                // Another transaction, or none, at the position: a kept
                // one is forgotten; one just found in the logs is not kept.
                TxAnswer::Other if kept => Outcome::Mislaid(Unsettled::OtherTx),
                TxAnswer::Other => Outcome::Failed(None, Unsettled::OtherTx),
                TxAnswer::Null if kept => Outcome::Mislaid(Unsettled::NoTx),
                TxAnswer::Null => Outcome::Failed(found, Unsettled::NoTx),
                // Not a transaction answer: it says nothing of the position,
                // as an envelope without a result says nothing.
                TxAnswer::Unreadable => Outcome::Failed(found, Unsettled::Malformed),
            },
            // A failed request says nothing of the position: kept.
            // An envelope without a result says nothing of the position.
            Some(Reply::Malformed) => Outcome::Failed(found, Unsettled::Malformed),
            Some(Reply::Failed) => Outcome::Failed(found, Unsettled::Rpc),
        };
    }
    outcomes
}

/// Release the save's locks before the caller defers failed rows. Dropping
/// a transaction only queues its rollback, so SKIP LOCKED on a second
/// connection could skip the very rows we need to defer.
/// If rollback fails, the session may still hold locks. Any rows skipped
/// during deferral remain due for a later attempt.
async fn finish_save<T>(
    tx: sqlx::Transaction<'_, sqlx::Postgres>,
    result: anyhow::Result<T>,
) -> anyhow::Result<T> {
    match result {
        Ok(saved) => {
            tx.commit().await?;
            Ok(saved)
        }
        Err(error) => {
            tx.rollback()
                .await
                .with_context(|| format!("rolling back failed curation save ({error:#})"))?;
            Err(error)
        }
    }
}

/// Saves a chunk's outcomes: each read event resolved, if its row is still
/// the version read with the same hash; each index found in the logs kept on its
/// row, and each mislaid one forgotten (same fence); each failed or mislaid
/// event deferred ([`defer`]); an event not reached left as it was. The
/// events resolved.
async fn save_chunk(
    pool: &PgPool,
    rows: &[Pending],
    outcomes: &[Outcome],
    deadline: std::time::Instant,
    lock_cap: std::time::Duration,
) -> anyhow::Result<usize> {
    let mut tx = bounded(pool, deadline, lock_cap).await?;
    let result = write_outcomes(&mut tx, rows, outcomes).await;
    finish_save(tx, result).await
}

async fn write_outcomes(
    conn: &mut PgConnection,
    rows: &[Pending],
    outcomes: &[Outcome],
) -> anyhow::Result<usize> {
    let net = ChainNet::Matic.db_name();
    let positions: Vec<(i64, i32)> = rows.iter().map(|p| (p.block, p.log_index)).collect();
    let free = lock_free(conn, &positions).await?;
    let held: Vec<(&Pending, &Outcome)> = rows
        .iter()
        .zip(outcomes)
        .filter(|(p, _)| free.contains(&(p.block, p.log_index)))
        .collect();
    let read: Vec<(&Pending, i32, Option<&str>)> = held
        .iter()
        .copied()
        .filter_map(|(p, o)| match o {
            Outcome::Read(index, curator) => Some((p, *index, curator.as_deref())),
            _ => None,
        })
        .collect();
    let mut resolved = 0;
    if !read.is_empty() {
        resolved += sqlx::query(
            "UPDATE shop.collection_event_tx x SET tx_index = u.t, resolved = true, curator = u.c, strict = true, reason = NULL \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[], $7::text[]) \
                  AS u(b, l, h, t, c, v) \
             WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l AND NOT x.resolved \
               AND x.tx_hash = u.h AND x.xmin::text = u.v",
        )
        .bind(net)
        .bind(read.iter().map(|(p, ..)| p.block).collect::<Vec<_>>())
        .bind(read.iter().map(|(p, ..)| p.log_index).collect::<Vec<_>>())
        .bind(read.iter().map(|(p, ..)| p.tx_hash.as_str()).collect::<Vec<_>>())
        .bind(read.iter().map(|(_, t, _)| *t).collect::<Vec<_>>())
        .bind(read.iter().map(|(.., c)| *c).collect::<Vec<_>>())
        .bind(read.iter().map(|(p, ..)| p.version.as_str()).collect::<Vec<_>>())
        .execute(&mut *conn)
        .await?
        .rows_usize();
    }
    let placed: Vec<(&Pending, i32)> = held
        .iter()
        .copied()
        .filter_map(|(p, o)| match o {
            Outcome::Placed(index) if p.tx_index.is_none() => Some((p, *index)),
            _ => None,
        })
        .collect();
    if !placed.is_empty() {
        sqlx::query(
            "UPDATE shop.collection_event_tx x SET tx_index = u.t \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[]) AS u(b, l, h, t, v) \
             WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l AND NOT x.resolved \
               AND x.tx_hash = u.h AND x.xmin::text = u.v",
        )
        .bind(net)
        .bind(placed.iter().map(|(p, _)| p.block).collect::<Vec<_>>())
        .bind(placed.iter().map(|(p, _)| p.log_index).collect::<Vec<_>>())
        .bind(placed.iter().map(|(p, _)| p.tx_hash.as_str()).collect::<Vec<_>>())
        .bind(placed.iter().map(|(_, t)| *t).collect::<Vec<_>>())
        .bind(placed.iter().map(|(p, _)| p.version.as_str()).collect::<Vec<_>>())
        .execute(&mut *conn)
        .await?;
    }
    let deferred: Vec<(&Pending, Defer, Option<Unsettled>)> = held
        .iter()
        .copied()
        .filter_map(|(p, o)| match o {
            // An event taken while its retry is ahead keeps its retry state:
            // a read that failed for its transaction settles nothing of it.
            _ if p.waiting => None,
            Outcome::Failed(found, why) => Some((
                p,
                Defer::Keep(found.filter(|_| p.tx_index.is_none())),
                Some(*why),
            )),
            Outcome::Mislaid(why) => Some((p, Defer::Forget, Some(*why))),
            _ => None,
        })
        .collect();
    if !deferred.is_empty() {
        defer_each(conn, &deferred).await?;
    }
    Ok(resolved)
}

/// What [`defer_each`] does with a row's kept index.
#[derive(Clone, Copy, Debug)]
enum Defer {
    /// Keeps it, or stores the one this attempt found (`Some`).
    Keep(Option<i32>),
    /// Forgets it.
    Forget,
}

/// Raises `attempts` of `rows` still unresolved and puts their next read off
/// (`retry_after`: 30 s, doubling per attempt, at most 6 h), so an event that
/// keeps failing neither goes first nor takes the gate's time on every
/// attempt. Warns at an event's 1st, 2nd, 4th, 8th... attempt. Each whole,
/// its `reason` as it was.
async fn defer(
    pool: &PgPool,
    rows: &[&Pending],
    deadline: std::time::Instant,
    lock_cap: std::time::Duration,
) -> anyhow::Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut tx = bounded(pool, deadline, lock_cap).await?;
    let positions: Vec<(i64, i32)> = rows.iter().map(|p| (p.block, p.log_index)).collect();
    let free = lock_free(&mut tx, &positions).await?;
    let whole: Vec<(&Pending, Defer, Option<Unsettled>)> = rows
        .iter()
        .filter(|p| free.contains(&(p.block, p.log_index)))
        .map(|p| (*p, Defer::Keep(None), None))
        .collect();
    defer_each(&mut tx, &whole).await?;
    tx.commit().await?;
    Ok(())
}

/// [`defer`], each row with what to do with its index and why it is
/// deferred (its `reason`; `None` keeps the one it has), fenced as every
/// other write here: the row must still be the version read with its hash,
/// so a row written again meanwhile takes no other row's failure.
async fn defer_each(
    conn: &mut PgConnection,
    rows: &[(&Pending, Defer, Option<Unsettled>)],
) -> anyhow::Result<()> {
    let tried: Vec<(i32, i64, i32, String, Option<String>)> = sqlx::query_as(
        "UPDATE shop.collection_event_tx x SET attempts = x.attempts + 1, \
             retry_after = timezone('UTC', now()) + least(interval '30 seconds' * power(2, least(x.attempts, 20)), interval '6 hours'), \
             tx_index = CASE WHEN u.forget THEN NULL ELSE coalesce(u.t, x.tx_index) END, \
             reason = coalesce(u.r, x.reason) \
         FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::text[], $6::int[], $7::bool[], $8::text[]) \
              AS u(b, l, h, v, t, forget, r) \
         WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l AND NOT x.resolved \
           AND x.tx_hash = u.h AND x.xmin::text = u.v \
         RETURNING x.attempts, x.block_number, x.log_index, x.tx_hash, x.reason",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(rows.iter().map(|(p, ..)| p.block).collect::<Vec<_>>())
    .bind(rows.iter().map(|(p, ..)| p.log_index).collect::<Vec<_>>())
    .bind(rows.iter().map(|(p, ..)| p.tx_hash.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|(p, ..)| p.version.as_str()).collect::<Vec<_>>())
    .bind(
        rows.iter()
            .map(|(_, d, _)| match d {
                Defer::Keep(found) => *found,
                Defer::Forget => None,
            })
            .collect::<Vec<_>>(),
    )
    .bind(rows.iter().map(|(_, d, _)| matches!(d, Defer::Forget)).collect::<Vec<_>>())
    .bind(rows.iter().map(|(.., why)| why.map(Unsettled::name)).collect::<Vec<_>>())
    .fetch_all(&mut *conn)
    .await?;
    let noted: Vec<&(i32, i64, i32, String, Option<String>)> = tried
        .iter()
        .filter(|(attempts, ..)| attempts.count_ones() == 1)
        .collect();
    if let Some((attempts, block, log_index, hash, reason)) = noted.first() {
        tracing::warn!(
            events = noted.len(),
            attempts,
            block,
            log_index,
            tx = %hash,
            reason = reason.as_deref().unwrap_or("unchanged row"),
            "collections matic: curation transactions unsettled (no matching log, no answer, another hash, an answer not well-formed, a committee call naming no curator, or a failed request); they go behind the others"
        );
    }
    Ok(())
}

/// The gate's curation step: [`recheck_until`] and [`resolve_curators_until`]
/// within one [`CURATION_BUDGET`], each with its own share, so neither
/// starves the other. The re-check takes at most half the resolver's
/// transactions, as positions ([`TXS_PER_GATE`]), and a third of the budget, bounded whole (its requests
/// and its database waits), and goes first, so an event it returns to
/// unresolved can be read in the same attempt; the resolver takes the rest
/// of the budget, two thirds at least, and reads the events never tried
/// first, so a large legacy population never holds new events back. Each
/// step's outcome, apart.
pub async fn curate(
    pool: &PgPool,
    rpc: &Rpc<'_>,
) -> (anyhow::Result<Rechecked>, anyhow::Result<usize>) {
    curate_within(pool, rpc, TXS_PER_GATE, TXS_PER_CHUNK, CURATION_BUDGET).await
}

async fn curate_within(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    budget: std::time::Duration,
) -> (anyhow::Result<Rechecked>, anyhow::Result<usize>) {
    let started = std::time::Instant::now();
    let rechecked = recheck_until(pool, rpc, recheck_page(page), chunk, started + budget / 3).await;
    let resolved =
        resolve_curators_until(pool, rpc, page, chunk, started + budget, budget / 3).await;
    (rechecked, resolved)
}

/// The rows the re-check takes per attempt for a resolver's `page`: half of
/// it, one at least.
fn recheck_page(page: i64) -> i64 {
    (page / 2).max(1)
}

/// What one attempt of [`recheck_until`] did: the rows it read and
/// classified (`checked`, its siblings in their transactions included), those
/// kept and marked strict, those returned to unresolved (`flipped`), the
/// flipped ones whose position gave an answer not well-formed, another
/// transaction or none (`unclassifiable`), and those whose read failed,
/// backed off unchecked (`deferred`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rechecked {
    pub checked: i64,
    pub kept: i64,
    pub flipped: i64,
    pub unclassifiable: i64,
    pub deferred: i64,
}

impl std::ops::AddAssign for Rechecked {
    fn add_assign(&mut self, other: Self) {
        self.checked += other.checked;
        self.kept += other.kept;
        self.flipped += other.flipped;
        self.unclassifiable += other.unclassifiable;
        self.deferred += other.deferred;
    }
}

/// A row resolved with a NULL curator before the strict rule, as the
/// re-check reads it: its position, hash, kept index and version (`xmin`).
#[derive(sqlx::FromRow)]
struct Legacy {
    block_number: i64,
    log_index: i32,
    tx_hash: String,
    tx_index: i32,
    version: String,
    /// Its retry is still ahead: taken with a due row at its position, it
    /// takes their verdict, but a failed read leaves its retry state alone.
    #[sqlx(default)]
    waiting: bool,
    /// The rows the selection matched, its cap aside.
    #[sqlx(default)]
    total: i64,
}

/// What the re-check concluded of a legacy row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// Its transaction calls no committee function: kept, marked strict.
    Keep,
    /// Anything else: returned to unresolved, with why (`None` for a curator,
    /// which the resolver reads at once) and whether its index is forgotten
    /// (its position holds another transaction, or none).
    Flip(Option<Unsettled>, bool),
    /// Its request failed: left unchecked, backed off.
    Defer,
    /// Not asked before the calls' end: left as it was.
    Untried,
}

/// [`recheck_until`] with its share of the whole [`CURATION_BUDGET`], for a
/// test.
#[cfg(test)]
pub async fn recheck_curators(pool: &PgPool, rpc: &Rpc<'_>) -> anyhow::Result<Rechecked> {
    let started = std::time::Instant::now();
    recheck_until(
        pool,
        rpc,
        recheck_page(TXS_PER_GATE),
        TXS_PER_CHUNK,
        started + CURATION_BUDGET / 3,
    )
    .await
}

/// Checks again the rows resolved with a NULL curator before the strict
/// rule (`NOT strict`), which may hide a committee call the old reading
/// could not tell from no call. Every node can: each is read by its stored
/// position through the walk's RPC (`eth_getTransactionByBlockNumberAndIndex`),
/// with the resolver's pacing ([`curation_envelopes`], [`TXS_PER_CHUNK`]),
/// `page` due positions at most, the one with the least tried due row first,
/// then the oldest, and checked against its own hash. A due row another
/// writer holds is not picked while it is held (`SKIP LOCKED`).
///
/// - A transaction that calls no committee function keeps the row resolved
///   and marks it `strict`.
/// - Anything else returns it to unresolved, its `reason` set, so the
///   resolver reads it under the strict rule: a committee call, with a
///   curator or without one (`undecodable`), an answer not well-formed
///   (`malformed`), another transaction or none at the position (`other_tx`,
///   `no_tx`; the index is forgotten and found again in the logs). A
///   returned row goes behind the events never tried (`attempts` at least
///   1, never lowered, so a row an older binary resolves again during a
///   rolling deploy comes back on its backoff). One whose transaction an
///   immediate read cannot settle (`undecodable`, `malformed`) waits its
///   backoff; a curator, another transaction or none is read at once.
/// - A failed request leaves it unchecked: it keeps reading as unknown, and
///   is deferred on its own backoff (`reason` `rpc`), so the next attempt
///   reads the rows behind it.
/// - The transaction's other legacy rows at its position are read with it:
///   the selection takes them, each with its version, up to
///   [`rows_per_attempt`] (the rows picked first), and
///   each takes the verdict through its own write, fenced as every write
///   here. A row
///   written since (a rewind, a replacement) is left alone and read again.
///
/// **Bounded whole** (one third of [`CURATION_BUDGET`]): its requests stop a
/// quarter of its share before its deadline, each waiting a quarter of the
/// share at most, so a stalled batch and a stalled request still leave time
/// for the requests after them and for the save; every transaction's lock
/// and statement waits end by the deadline, and the step is cut there.
///
/// Every write requires the row to be the version read, with its hash and
/// index, still resolved NULL and unmarked: a rewind or a write since the
/// read leaves it alone. A checked row is strict or unresolved, so it is
/// never read again: the step is idempotent, and a restart goes on with
/// the rows left. The counts are raised in `shop.curation_recheck` in the
/// transaction that writes the rows.
async fn recheck_until(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    deadline: std::time::Instant,
) -> anyhow::Result<Rechecked> {
    let mut done = Rechecked::default();
    let outcome = tokio::time::timeout_at(
        tokio::time::Instant::from_std(deadline),
        recheck_share(pool, rpc, page, chunk, deadline, &mut done),
    )
    .await
    .unwrap_or_else(|_| {
        Err(anyhow::anyhow!(
            "the check ran out of its share of the gate"
        ))
    });
    if done != Rechecked::default() {
        tracing::info!(
            checked = done.checked,
            kept = done.kept,
            flipped = done.flipped,
            unclassifiable = done.unclassifiable,
            deferred = done.deferred,
            "collections matic: curations resolved before the strict rule checked again"
        );
    }
    outcome.map(|()| done)
}

/// [`recheck_until`]'s work, its progress in `done` as each chunk is saved.
async fn recheck_share(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    page: i64,
    chunk: usize,
    deadline: std::time::Instant,
    done: &mut Rechecked,
) -> anyhow::Result<()> {
    let share = deadline.saturating_duration_since(std::time::Instant::now());
    let calls_end = deadline - share / 4;
    let cap = share / 4;
    // The work: the due positions, the one with the least tried, then the
    // oldest, due row first, `page` of them. A due row another writer holds
    // is not picked while it is held (`SKIP LOCKED`). Then, for the fence,
    // every legacy row of those transactions at those positions, each with
    // its version, up to the attempt's rows: the rows picked first (`due`),
    // then their positions' other due rows (one held by another writer
    // among them), then those waiting their retry, so no other row pushes
    // the picked ones out. Each position's rows come together, for its one
    // read. The selection's row locks end with its transaction, committed at
    // once, so the saves after the reads find the rows free.
    let mut tx = bounded(pool, deadline, cap).await?;
    let rows: Vec<Legacy> = sqlx::query_as(
        "WITH due AS ( \
             SELECT block_number, log_index, tx_hash, tx_index, attempts \
             FROM shop.collection_event_tx \
             WHERE network = $1 AND resolved AND curator IS NULL AND NOT strict \
               AND (retry_after IS NULL OR retry_after <= timezone('UTC', now())) \
             ORDER BY attempts, block_number, log_index LIMIT $3 \
             FOR UPDATE SKIP LOCKED), \
         ranked AS ( \
             SELECT block_number, tx_hash, tx_index, \
                    row_number() OVER (ORDER BY attempts, block_number, log_index) AS rank \
             FROM due), \
         positions AS ( \
             SELECT block_number, tx_hash, tx_index, min(rank) AS rank FROM ranked \
             GROUP BY 1, 2, 3 ORDER BY 4 LIMIT $2), \
         kept AS ( \
             SELECT x.block_number, x.log_index, x.tx_hash, x.tx_index, \
                    x.xmin::text AS version, p.rank, \
                    coalesce(x.retry_after > timezone('UTC', now()), false) AS waiting, \
                    count(*) OVER () AS total \
             FROM shop.collection_event_tx x \
             JOIN positions p ON p.block_number = x.block_number AND p.tx_hash = x.tx_hash \
                             AND p.tx_index = x.tx_index \
             LEFT JOIN due d ON d.block_number = x.block_number AND d.log_index = x.log_index \
             WHERE x.network = $1 AND x.resolved AND x.curator IS NULL AND NOT x.strict \
             ORDER BY d.log_index IS NULL, waiting, p.rank, x.log_index LIMIT $3) \
         SELECT block_number, log_index, tx_hash, tx_index, version, waiting, total \
         FROM kept ORDER BY rank, waiting, log_index",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(page)
    .bind(rows_per_attempt(page))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let total = rows.first().map_or(0, |r| r.total);
    let left = casts::page(total).saturating_sub(rows.len());
    let positions = groups(rows, |a, b| {
        a.block_number == b.block_number && a.tx_index == b.tx_index && a.tx_hash == b.tx_hash
    });
    if left > 0 {
        tracing::info!(
            left,
            "collections matic: legacy curation rows past the check's rows, left for a later attempt"
        );
    }
    let mut positions = positions.into_iter().peekable();
    while positions.peek().is_some() {
        if std::time::Instant::now() >= calls_end {
            break;
        }
        let rows: Vec<Legacy> = positions.by_ref().take(chunk.max(1)).flatten().collect();
        let rows = rows.as_slice();
        let verdicts = recheck_chunk(rpc, rows, calls_end, cap).await;
        match save_recheck_by(pool, rows, &verdicts, deadline, cap).await {
            Ok(saved) => *done += saved,
            Err(e) => {
                tracing::warn!(
                    error = %format!("{e:#}"),
                    rows = rows.len(),
                    "collections matic: saving a chunk of curation checks failed"
                );
                // Its due rows behind the others, if the share and their
                // locks allow; the next chunk runs either way.
                let due: Vec<(&Legacy, Option<Unsettled>)> = rows
                    .iter()
                    .filter(|r| !r.waiting)
                    .map(|r| (r, None))
                    .collect();
                let deferred = async {
                    let mut tx = bounded(pool, deadline, cap).await?;
                    let positions: Vec<(i64, i32)> = due
                        .iter()
                        .map(|(r, _)| (r.block_number, r.log_index))
                        .collect();
                    let free = lock_free(&mut tx, &positions).await?;
                    let due: Vec<(&Legacy, Option<Unsettled>)> = due
                        .iter()
                        .copied()
                        .filter(|(r, _)| free.contains(&(r.block_number, r.log_index)))
                        .collect();
                    defer_legacy(&mut tx, &due).await?;
                    tx.commit().await?;
                    anyhow::Ok(())
                };
                if let Err(e) = deferred.await {
                    tracing::warn!(
                        error = %format!("{e:#}"),
                        "collections matic: deferring a chunk of curation checks failed"
                    );
                }
            }
        }
    }
    Ok(())
}

/// A transaction whose statements end by `deadline` and whose lock waits
/// end by `lock_cap` too (`statement_timeout`, `lock_timeout`), as the
/// repair's do, so a row another writer holds costs one wait, and the
/// attempt goes on with the next chunk; an error once `deadline` has passed.
async fn bounded(
    pool: &PgPool,
    deadline: std::time::Instant,
    lock_cap: std::time::Duration,
) -> anyhow::Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let left = time_left(deadline);
    anyhow::ensure!(!left.is_zero(), "the gate's curation time has passed");
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', $1, true), set_config('statement_timeout', $2, true)",
    )
    .bind(format!("{}ms", left.min(lock_cap).as_millis().max(1)))
    .bind(format!("{}ms", left.as_millis().max(1)))
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}

/// The rows at `positions` (block, log index) the transaction `conn` could
/// lock now (`FOR UPDATE SKIP LOCKED`): a row another writer holds is
/// skipped, never waited on, and left as it is for a later attempt.
async fn lock_free(
    conn: &mut PgConnection,
    positions: &[(i64, i32)],
) -> anyhow::Result<HashSet<(i64, i32)>> {
    let locked: Vec<(i64, i32)> = sqlx::query_as(
        "SELECT x.block_number, x.log_index FROM shop.collection_event_tx x \
         JOIN UNNEST($2::bigint[], $3::int[]) AS u(b, l) \
           ON x.network = $1 AND x.block_number = u.b AND x.log_index = u.l \
         FOR UPDATE OF x SKIP LOCKED",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(positions.iter().map(|(b, _)| *b).collect::<Vec<_>>())
    .bind(positions.iter().map(|(_, l)| *l).collect::<Vec<_>>())
    .fetch_all(&mut *conn)
    .await?;
    Ok(locked.into_iter().collect())
}

/// Each of `rows`' verdicts, from one read per transaction position, the
/// requests ending by `calls_end`, each waiting `cap` at most.
async fn recheck_chunk(
    rpc: &Rpc<'_>,
    rows: &[Legacy],
    calls_end: std::time::Instant,
    cap: std::time::Duration,
) -> Vec<Verdict> {
    let positions: BTreeSet<(i64, i32)> =
        rows.iter().map(|r| (r.block_number, r.tx_index)).collect();
    let requests: Vec<(&str, Value)> = positions
        .iter()
        .map(|(block, index)| {
            (
                "eth_getTransactionByBlockNumberAndIndex",
                json!([format!("0x{block:x}"), format!("0x{index:x}")]),
            )
        })
        .collect();
    let replies = curation_envelopes(rpc, &requests, calls_end, cap).await;
    let answered: HashMap<(i64, i32), Reply> = positions.iter().copied().zip(replies).collect();
    rows.iter()
        .map(|r| match answered.get(&(r.block_number, r.tx_index)) {
            None | Some(Reply::Untried) => Verdict::Untried,
            Some(Reply::Failed) => Verdict::Defer,
            // No answer to read; it says nothing of the position either.
            Some(Reply::Malformed) => Verdict::Flip(Some(Unsettled::Malformed), false),
            Some(Reply::Answer(tx)) => match tx_answer(tx, &r.tx_hash) {
                TxAnswer::Own(Some(curations::Committee::NotCalled)) => Verdict::Keep,
                TxAnswer::Own(Some(curations::Committee::Curator(_))) => Verdict::Flip(None, false),
                TxAnswer::Own(Some(curations::Committee::Undecodable)) => {
                    Verdict::Flip(Some(Unsettled::Undecodable), false)
                }
                TxAnswer::Own(None) | TxAnswer::Unreadable => {
                    Verdict::Flip(Some(Unsettled::Malformed), false)
                }
                TxAnswer::Other => Verdict::Flip(Some(Unsettled::OtherTx), true),
                TxAnswer::Null => Verdict::Flip(Some(Unsettled::NoTx), true),
            },
        })
        .collect()
}

/// Whether a flip's reason makes it unclassifiable: its position gave no
/// well-formed answer for its own transaction.
fn unclassifiable(reason: Option<&str>) -> bool {
    [Unsettled::Malformed, Unsettled::OtherTx, Unsettled::NoTx]
        .iter()
        .any(|why| reason == Some(why.name()))
}

/// [`save_recheck_by`] with five seconds to run, for a test.
#[cfg(test)]
async fn save_recheck(
    pool: &PgPool,
    rows: &[Legacy],
    verdicts: &[Verdict],
) -> anyhow::Result<Rechecked> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    save_recheck_by(
        pool,
        rows,
        verdicts,
        deadline,
        std::time::Duration::from_secs(5),
    )
    .await
}

/// Saves a chunk's verdicts, the deferrals and the counts in one
/// transaction whose waits end by `deadline`. Each write requires its row
/// as it was read: still resolved NULL and unmarked, at the position and
/// with the hash read, and the version (`xmin`) the selection took. A row
/// that does not match is left as it is, written nothing for and counted
/// nowhere, and read again. What it did.
async fn save_recheck_by(
    pool: &PgPool,
    rows: &[Legacy],
    verdicts: &[Verdict],
    deadline: std::time::Instant,
    lock_cap: std::time::Duration,
) -> anyhow::Result<Rechecked> {
    let mut tx = bounded(pool, deadline, lock_cap).await?;
    let result = write_verdicts(&mut tx, rows, verdicts).await;
    finish_save(tx, result).await
}

async fn write_verdicts(
    conn: &mut PgConnection,
    rows: &[Legacy],
    verdicts: &[Verdict],
) -> anyhow::Result<Rechecked> {
    let net = ChainNet::Matic.db_name();
    let positions: Vec<(i64, i32)> = rows.iter().map(|r| (r.block_number, r.log_index)).collect();
    let free = lock_free(conn, &positions).await?;
    let held: Vec<(&Legacy, &Verdict)> = rows
        .iter()
        .zip(verdicts)
        .filter(|(r, _)| free.contains(&(r.block_number, r.log_index)))
        .collect();
    let kept: Vec<&Legacy> = held
        .iter()
        .copied()
        .filter_map(|(r, v)| (*v == Verdict::Keep).then_some(r))
        .collect();
    let flipped: Vec<(&Legacy, Option<Unsettled>, bool)> = held
        .iter()
        .copied()
        .filter_map(|(r, v)| match v {
            Verdict::Flip(why, forget) => Some((r, *why, *forget)),
            _ => None,
        })
        .collect();
    let deferred: Vec<(&Legacy, Option<Unsettled>)> = held
        .iter()
        .copied()
        // A row taken while its retry is ahead keeps its retry state.
        .filter_map(|(r, v)| {
            (*v == Verdict::Defer && !r.waiting).then_some((r, Some(Unsettled::Rpc)))
        })
        .collect();
    let mut done = Rechecked::default();
    if !kept.is_empty() {
        done.kept = sqlx::query(
            "UPDATE shop.collection_event_tx x SET strict = true, reason = NULL, retry_after = NULL \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[]) AS u(b, l, h, t, v) \
             WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l \
               AND x.resolved AND x.curator IS NULL AND NOT x.strict \
               AND x.tx_hash = u.h AND x.tx_index = u.t AND x.xmin::text = u.v",
        )
        .bind(net)
        .bind(kept.iter().map(|r| r.block_number).collect::<Vec<_>>())
        .bind(kept.iter().map(|r| r.log_index).collect::<Vec<_>>())
        .bind(kept.iter().map(|r| r.tx_hash.as_str()).collect::<Vec<_>>())
        .bind(kept.iter().map(|r| r.tx_index).collect::<Vec<_>>())
        .bind(kept.iter().map(|r| r.version.as_str()).collect::<Vec<_>>())
        .execute(&mut *conn)
        .await?
        .rows_i64();
    }
    if !flipped.is_empty() {
        let returned: Vec<Option<String>> = sqlx::query_scalar(
            "UPDATE shop.collection_event_tx x SET resolved = false, curator = NULL, strict = false, \
                 reason = u.r, attempts = greatest(x.attempts, 1), \
                 retry_after = CASE WHEN u.r IN ('undecodable', 'malformed') \
                     THEN timezone('UTC', now()) + least(interval '30 seconds' * power(2, least(x.attempts, 20)), interval '6 hours') \
                 END, \
                 tx_index = CASE WHEN u.forget THEN NULL ELSE x.tx_index END \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[], $7::text[], $8::bool[]) \
                  AS u(b, l, h, t, v, r, forget) \
             WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l \
               AND x.resolved AND x.curator IS NULL AND NOT x.strict \
               AND x.tx_hash = u.h AND x.tx_index = u.t AND x.xmin::text = u.v \
             RETURNING x.reason",
        )
        .bind(net)
        .bind(flipped.iter().map(|(r, ..)| r.block_number).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(r, ..)| r.log_index).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(r, ..)| r.tx_hash.as_str()).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(r, ..)| r.tx_index).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(r, ..)| r.version.as_str()).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(_, why, _)| why.map(Unsettled::name)).collect::<Vec<_>>())
        .bind(flipped.iter().map(|(.., forget)| *forget).collect::<Vec<_>>())
        .fetch_all(&mut *conn)
        .await?;
        done.flipped = casts::len_i64(returned.len());
        done.unclassifiable = casts::len_i64(
            returned
                .iter()
                .filter(|r| unclassifiable(r.as_deref()))
                .count(),
        );
    }
    done.checked = done.kept + done.flipped;
    if done.checked > 0 {
        sqlx::query(
            "INSERT INTO shop.curation_recheck (network, checked, kept, flipped, unclassifiable) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (network) DO UPDATE SET checked = shop.curation_recheck.checked + EXCLUDED.checked, \
                 kept = shop.curation_recheck.kept + EXCLUDED.kept, \
                 flipped = shop.curation_recheck.flipped + EXCLUDED.flipped, \
                 unclassifiable = shop.curation_recheck.unclassifiable + EXCLUDED.unclassifiable",
        )
        .bind(net)
        .bind(done.checked)
        .bind(done.kept)
        .bind(done.flipped)
        .bind(done.unclassifiable)
        .execute(&mut *conn)
        .await?;
    }
    if !deferred.is_empty() {
        done.deferred = defer_legacy(conn, &deferred).await?;
    }
    Ok(done)
}

/// Raises `attempts` of legacy rows still resolved NULL and unmarked, and
/// puts their next check off as [`defer_each`] does, with their `reason`
/// (`None` keeps the one they have). Fenced on the version read. How many.
async fn defer_legacy(
    conn: &mut PgConnection,
    rows: &[(&Legacy, Option<Unsettled>)],
) -> anyhow::Result<i64> {
    let deferred = sqlx::query(
        "UPDATE shop.collection_event_tx x SET attempts = x.attempts + 1, \
             retry_after = timezone('UTC', now()) + least(interval '30 seconds' * power(2, least(x.attempts, 20)), interval '6 hours'), \
             reason = coalesce(u.r, x.reason) \
         FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::text[], $6::text[]) AS u(b, l, h, v, r) \
         WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l \
           AND x.resolved AND x.curator IS NULL AND NOT x.strict \
           AND x.tx_hash = u.h AND x.xmin::text = u.v",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(rows.iter().map(|(r, _)| r.block_number).collect::<Vec<_>>())
    .bind(rows.iter().map(|(r, _)| r.log_index).collect::<Vec<_>>())
    .bind(rows.iter().map(|(r, _)| r.tx_hash.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|(r, _)| r.version.as_str()).collect::<Vec<_>>())
    .bind(rows.iter().map(|(_, why)| why.map(Unsettled::name)).collect::<Vec<_>>())
    .execute(&mut *conn)
    .await?
    .rows_i64();
    Ok(deferred)
}

/// The curation rows' settlement for `/v1/indexes`, read on `conn`: the rows
/// whose last read settled nothing, by `reason` (each of [`Unsettled::ALL`],
/// 0 included), and the re-check's cumulative counts. With a `deadline`, each
/// statement ends by it, server side.
pub(super) async fn curation_settlement(
    conn: &mut PgConnection,
    deadline: Option<std::time::Instant>,
) -> sqlx::Result<Value> {
    if let Some(deadline) = deadline {
        super::curation_attestation::bound(&mut *conn, deadline).await?;
    }
    let by: Vec<(String, i64)> = sqlx::query_as(
        "SELECT reason, count(*) FROM shop.collection_event_tx \
         WHERE network = 'matic' AND reason IS NOT NULL \
           AND (NOT resolved OR (curator IS NULL AND NOT strict)) GROUP BY reason",
    )
    .fetch_all(&mut *conn)
    .await?;
    let reasons: serde_json::Map<String, Value> = Unsettled::ALL
        .iter()
        .map(|why| {
            let n = by
                .iter()
                .find(|(r, _)| r == why.name())
                .map_or(0, |(_, n)| *n);
            (why.name().to_string(), json!(n))
        })
        .collect();
    if let Some(deadline) = deadline {
        super::curation_attestation::bound(&mut *conn, deadline).await?;
    }
    let recheck: Option<(i64, i64, i64, i64)> = sqlx::query_as(
        "SELECT checked, kept, flipped, unclassifiable FROM shop.curation_recheck WHERE network = 'matic'",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (checked, kept, flipped, unclassifiable) = recheck.unwrap_or_default();
    Ok(json!({
        "reasons": reasons,
        "recheck": {
            "checked": checked, "kept": kept, "flipped": flipped, "unclassifiable": unclassifiable,
        },
    }))
}

#[cfg(test)]
mod factory_slot_tests;

#[cfg(test)]
mod tests {
    #![allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_precision_loss,
        reason = "test fixtures use small literal values"
    )]

    use super::*;
    use alloy_primitives::LogData;
    use std::sync::Arc;

    use crate::chain_index::logs::{LogSource, Read, Window};
    use crate::chain_index::rpc::{BlockHeader, RpcError};

    const V3: &str = "0x3195e88ae10704b359764cb38e429d24f1c2f781";
    /// The collection the fixture follows from its creation (block 97,707,994).
    const CREATED: &str = "0x5f255679f7192bae8440746311757c4a5f752107";
    /// An older collection the fixture holds a manager grant and a rescue of.
    const OLDER: &str = "0xa968767179877418fe9313a54a3abe4d1ee24f0f";
    const CREATOR: &str = "0x23be90335e79d3245615985d91f69814f98a0fab";

    /// Real Polygon logs: the factory's ProxyCreated of `CREATED` and every
    /// log both collections emitted from then to block 97,895,000, the
    /// collection topics and others (Transfer, BaseURI, meta-transactions).
    fn fixture() -> Vec<RpcLog> {
        serde_json::from_str(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/services/catalyst/tests/fixtures/shop/collections-polygon-logs.json"
        )))
        .unwrap()
    }

    fn at(logs: &[RpcLog], block: i64, index: i64) -> &RpcLog {
        logs.iter()
            .find(|l| chain_walk::log_position(l) == (block, index))
            .unwrap()
    }

    fn rpc_log(address: &str, data: LogData, block: u64, index: u64) -> RpcLog {
        RpcLog {
            address: address.into(),
            topics: data.topics().iter().map(|t| format!("{t:#x}")).collect(),
            data: format!("0x{}", hex::encode(&data.data)),
            block_number: format!("0x{block:x}"),
            log_index: format!("0x{index:x}"),
            block_timestamp: None,
            block_hash: None,
            transaction_hash: None,
        }
    }

    #[test]
    fn topics_are_the_contracts_event_signatures() {
        let expect = [
            (
                Factory::ProxyCreated::SIGNATURE_HASH,
                "0xcfaab0d6675a72a93c114f48dd85add1076be0c88545968759ef034da7ad146f",
            ),
            (
                Collection::AddItem::SIGNATURE_HASH,
                "0x1464db75caec2c4f1b56b5246ef01a229ff5edc3b0fcf9b2953fec53b3987d8f",
            ),
            (
                Collection::RescueItem::SIGNATURE_HASH,
                "0x87a972ab2db2d47a0bbefe72cefc4fe5a38b1b9d2bc4b9f366b59fdb6dbd9581",
            ),
            (
                Collection::UpdateItemData::SIGNATURE_HASH,
                "0xc3835f7dd5063bbc8fdc7077944498159008d73d30bf55fe6513e683c8c38209",
            ),
            (
                Collection::Issue::SIGNATURE_HASH,
                super::super::sales_index::TOPIC_ISSUE,
            ),
            (
                Collection::SetGlobalMinter::SIGNATURE_HASH,
                "0x27defe4b442489e757345f4f743096c5db8d2399e1474bb9653118cdf5313869",
            ),
            (
                Collection::SetGlobalManager::SIGNATURE_HASH,
                "0x68bb2af98a57ecc88afb707f2d75e1e253c3e30191071548355731e21322a432",
            ),
            (
                Collection::SetItemMinter::SIGNATURE_HASH,
                "0x45a634291439a8ec187e2b70279696615889c34c17c3a1208a7f85544e13b565",
            ),
            (
                Collection::SetItemManager::SIGNATURE_HASH,
                "0x1271b13cf757efd2a177fe5f26c2111b69ce904f1d0e3372832dc4e4773298cc",
            ),
            (
                Collection::SetApproved::SIGNATURE_HASH,
                "0x9ea3c7bd2b8ff87a3768286a529f5932ca385584c8ddf42eea8eade2ac1fb121",
            ),
            (
                Collection::SetEditable::SIGNATURE_HASH,
                "0xc8ca126810b77bfdcb10ae82ef3bc72619d404f9e3c4bf2057f03f057dcf230a",
            ),
            (
                Collection::Complete::SIGNATURE_HASH,
                "0x01b7dcb42d49142a99e4c98da755263c600213a33b780986779405b9823501d3",
            ),
            (
                Collection::CreatorshipTransferred::SIGNATURE_HASH,
                "0xf25c6226b06a6bf4b2c2391bb66962bb4290c323cf8b5814efb185aba3f42d5f",
            ),
            (
                Collection::OwnershipTransferred::SIGNATURE_HASH,
                "0x8be0079c531659141344cd1fd0a4f28419497f9722a3daafe3b4186f6b6457e0",
            ),
        ];
        for (topic, hex) in expect {
            assert_eq!(format!("{topic:#x}"), hex);
        }
        assert_eq!(
            COLLECTION_TOPICS.len(),
            expect.len() - 1,
            "every collection topic is walked"
        );
    }

    #[test]
    fn factories_match_the_pinned_address_book() {
        let pinned: Value = serde_json::from_str(include_str!("../evm/addresses.json")).unwrap();
        let book = |name: &str| pinned["matic"][name].as_str().unwrap().to_lowercase();
        assert_eq!(
            FACTORIES.map(|(f, _)| f.to_string()),
            [book("CollectionFactory"), book("CollectionFactoryV3")]
        );
    }

    /// The real creation transaction and the collection's later logs decode
    /// to the rows the projection needs; the logs of other topics are not rows.
    #[test]
    fn real_polygon_logs_decode_to_rows() {
        let logs = fixture();
        let row = |block, index| {
            decode_log(POLYGON, at(&logs, block, index), 7)
                .unwrap()
                .unwrap()
        };
        let created = row(97_707_994, 30);
        assert_eq!(
            (
                created.kind,
                created.contract_address.as_str(),
                created.account.as_deref()
            ),
            (KIND_PROXY_CREATED, CREATED, Some(V3))
        );
        assert_eq!(
            (created.block_number, created.log_index, created.block_time),
            (97_707_994, 30, 7)
        );
        let init_owner = row(97_707_994, 31);
        assert_eq!(
            (
                init_owner.kind,
                init_owner.previous_account.as_deref(),
                init_owner.account.as_deref()
            ),
            (
                KIND_OWNERSHIP_TRANSFERRED,
                Some("0x0000000000000000000000000000000000000000"),
                Some(V3)
            )
        );
        let handed = row(97_707_994, 36);
        assert_eq!(
            (
                handed.previous_account.as_deref(),
                handed.account.as_deref()
            ),
            (Some(V3), Some("0xbf6755a83c0dcdbb2933a96ea778e00b717d7004"))
        );
        let helmet = row(97_707_994, 33);
        assert_eq!(helmet.kind, KIND_ADD_ITEM);
        assert_eq!(helmet.contract_address, CREATED);
        assert_eq!(helmet.item_id.as_deref(), Some("0"));
        assert_eq!(helmet.rarity.as_deref(), Some("epic"));
        assert_eq!(helmet.max_supply.as_deref(), Some("1000"));
        assert_eq!(
            helmet.amount.as_deref(),
            Some(U256::MAX.to_string().as_str()),
            "the builder's not-for-sale price"
        );
        assert_eq!(helmet.beneficiary.as_deref(), Some(CREATOR));
        assert_eq!(
            helmet.metadata.as_deref(),
            Some(
                "1:w:Vintage Leather Helmet:Vintage racing leather with stitched detail and warm nickel.:helmet:BaseMale,BaseFemale"
            )
        );
        assert_eq!(helmet.content_hash.as_deref(), Some(""));
        assert_eq!(row(97_707_994, 34).rarity.as_deref(), Some("legendary"));
        assert_eq!(row(97_707_994, 35).kind, KIND_COMPLETE);
        let rescue = row(97_732_792, 9);
        assert_eq!(
            (rescue.kind, rescue.item_id.as_deref()),
            (KIND_RESCUE_ITEM, Some("0"))
        );
        assert_eq!(
            rescue.content_hash.as_deref(),
            Some("bafkreihkpym6g2ykw4ah7nu4435jubdtaxpjrrvcn4jre3dfxqd5k634em")
        );
        assert_eq!(rescue.metadata, helmet.metadata);
        let approved = row(97_732_808, 165);
        assert_eq!(
            (approved.kind, approved.flag),
            (KIND_SET_APPROVED, Some(true))
        );
        let mint = row(97_751_770, 85);
        assert_eq!(
            (
                mint.kind,
                mint.item_id.as_deref(),
                mint.amount.as_deref(),
                mint.account.as_deref()
            ),
            (KIND_ISSUE, Some("0"), Some("1"), Some(CREATOR))
        );
        let minter = row(97_754_539, 3);
        assert_eq!(
            (minter.kind, minter.account.as_deref(), minter.flag),
            (
                KIND_SET_GLOBAL_MINTER,
                Some("0xc36f78a5a475576edaf6c9010ddb5c968fb0a0de"),
                Some(true)
            )
        );
        let manager = row(97_012_160, 65);
        assert_eq!(
            (
                manager.kind,
                manager.contract_address.as_str(),
                manager.account.as_deref(),
                manager.flag
            ),
            (
                KIND_SET_GLOBAL_MANAGER,
                OLDER,
                Some("0xe44ecce4e86c2263a093415da2bbdcecb1a4a1c6"),
                Some(true)
            )
        );
        // Transfer (the nft index's), BaseURI and the meta-transaction log.
        for (block, index) in [(97_751_770, 84), (97_707_994, 32), (97_751_770, 83)] {
            assert_eq!(
                decode_log(POLYGON, at(&logs, block, index), 7).unwrap(),
                None
            );
        }
        let rows = logs
            .iter()
            .filter_map(|l| decode_log(POLYGON, l, 7).unwrap())
            .count();
        assert_eq!(rows, 19);
    }

    /// The kinds the fixture lacks, from logs encoded with the contracts' ABI.
    #[test]
    fn every_other_kind_decodes_from_the_contract_abi() {
        let c = Address::repeat_byte(0xc1);
        let who = Address::repeat_byte(0xab);
        let decode = |data: LogData| {
            decode_log(POLYGON, &rpc_log(&address(c), data, 9, 2), 1)
                .unwrap()
                .unwrap()
        };
        let update = decode(
            Collection::UpdateItemData {
                _itemId: U256::from(4),
                _price: U256::from(5_000u64),
                _beneficiary: who,
                _metadata: "1:e:Wave:hi:greetings:BaseMale:1:so".into(),
            }
            .encode_log_data(),
        );
        assert_eq!(
            (
                update.kind,
                update.item_id.as_deref(),
                update.amount.as_deref(),
                update.beneficiary.as_deref()
            ),
            (
                KIND_UPDATE_ITEM_DATA,
                Some("4"),
                Some("5000"),
                Some(address(who).as_str())
            )
        );
        assert_eq!(
            update.metadata.as_deref(),
            Some("1:e:Wave:hi:greetings:BaseMale:1:so")
        );
        let item_minter = decode(
            Collection::SetItemMinter {
                _itemId: U256::from(3),
                _minter: who,
                _value: U256::MAX,
            }
            .encode_log_data(),
        );
        assert_eq!(
            (
                item_minter.kind,
                item_minter.item_id.as_deref(),
                item_minter.account.as_deref()
            ),
            (KIND_SET_ITEM_MINTER, Some("3"), Some(address(who).as_str()))
        );
        assert_eq!(item_minter.amount, Some(U256::MAX.to_string()));
        let item_manager = decode(
            Collection::SetItemManager {
                _itemId: U256::from(3),
                _manager: who,
                _value: false,
            }
            .encode_log_data(),
        );
        assert_eq!(
            (item_manager.kind, item_manager.flag),
            (KIND_SET_ITEM_MANAGER, Some(false))
        );
        let editable = decode(
            Collection::SetEditable {
                _previousValue: true,
                _newValue: false,
            }
            .encode_log_data(),
        );
        assert_eq!(
            (editable.kind, editable.flag),
            (KIND_SET_EDITABLE, Some(false))
        );
        let creator = decode(
            Collection::CreatorshipTransferred {
                _previousCreator: Address::repeat_byte(0xcc),
                _newCreator: who,
            }
            .encode_log_data(),
        );
        assert_eq!(
            (
                creator.kind,
                creator.previous_account.as_deref(),
                creator.account.as_deref()
            ),
            (
                KIND_CREATORSHIP_TRANSFERRED,
                Some(address(Address::repeat_byte(0xcc)).as_str()),
                Some(address(who).as_str())
            )
        );
        assert_eq!(creator.contract_address, address(c));
    }

    /// Bytes `text` cannot hold are dropped, invalid UTF-8 is replaced; a
    /// ProxyCreated from another contract and a payload that does not decode
    /// fail instead of being skipped.
    #[test]
    fn odd_payloads_are_stored_or_refused_never_skipped() {
        let c = address(Address::repeat_byte(0xc1));
        let item = Collection::Item {
            rarity: "ep\0ic".into(),
            maxSupply: U256::from(10),
            totalSupply: U256::ZERO,
            price: U256::from(1),
            beneficiary: Address::repeat_byte(0xbe),
            metadata: "1:w:A\0B:d:hat:BaseMale".into(),
            contentHash: String::new(),
        };
        let added = decode_log(
            POLYGON,
            &rpc_log(
                &c,
                Collection::AddItem {
                    _itemId: U256::from(1),
                    _item: item,
                }
                .encode_log_data(),
                9,
                0,
            ),
            1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(added.rarity.as_deref(), Some("epic"));
        assert_eq!(added.metadata.as_deref(), Some("1:w:AB:d:hat:BaseMale"));
        let mut bad_utf8 = rpc_log(
            &c,
            Collection::RescueItem {
                _itemId: U256::from(1),
                _contentHash: "h".into(),
                _metadata: "xyz".into(),
            }
            .encode_log_data(),
            9,
            1,
        );
        // The metadata's three bytes are the last word's first three.
        let at = bad_utf8.data.len() - 64;
        bad_utf8.data.replace_range(at..at + 2, "ff");
        let rescue = decode_log(POLYGON, &bad_utf8, 1).unwrap().unwrap();
        assert_eq!(rescue.metadata.as_deref(), Some("\u{fffd}yz"));

        let foreign = rpc_log(
            &c,
            Factory::ProxyCreated {
                _address: Address::repeat_byte(0x11),
                _salt: B256::ZERO,
            }
            .encode_log_data(),
            9,
            2,
        );
        assert!(
            decode_log(POLYGON, &foreign, 1)
                .unwrap_err()
                .to_string()
                .contains("not a collection factory")
        );
        let mut short = rpc_log(
            &c,
            Collection::SetApproved {
                _previousValue: false,
                _newValue: true,
            }
            .encode_log_data(),
            9,
            3,
        );
        short.data.truncate(66);
        assert!(decode_log(POLYGON, &short, 1).is_err());
    }

    #[test]
    fn the_filter_takes_each_factory_and_its_collections_from_its_deployment() {
        let known = vec![
            (
                "0x00000000000000000000000000000000000000a2".to_string(),
                Some(FACTORIES[0].0.to_string()),
            ),
            (
                "0x00000000000000000000000000000000000000a3".to_string(),
                Some(FACTORIES[1].0.to_string()),
            ),
            (
                "0x00000000000000000000000000000000000000aa".to_string(),
                None,
            ),
        ];
        let (groups, filter) = groups_for(POLYGON, FACTORIES[1].1 - 1, &known);
        assert_eq!(groups[0].addresses, vec![FACTORIES[0].0.to_string()]);
        assert_eq!(
            groups[1].addresses,
            vec![
                "0x00000000000000000000000000000000000000a2",
                "0x00000000000000000000000000000000000000aa"
            ]
        );
        assert_eq!(filter.len(), 2);
        let (groups, filter) = groups_for(POLYGON, FACTORIES[1].1, &known);
        assert_eq!(groups[0].addresses.len(), 2);
        assert_eq!(groups[1].addresses.len(), 3);
        assert!(filter.contains("0x00000000000000000000000000000000000000a3"));
        assert_eq!(
            groups[1].topics[0].as_array().unwrap().len(),
            COLLECTION_TOPICS.len()
        );
        let (groups, _) = groups_for(POLYGON, FACTORIES[0].1, &[]);
        assert_eq!(groups.len(), 1, "no collection yet, no empty group");
    }

    #[test]
    fn a_seed_needs_all_five_answers() {
        let answers: [Answer; 5] = [
            Ok(Some("World Track Memorabilia".to_string().abi_encode())),
            Ok(Some("DCL-WRLDTRCKMMRBL".to_string().abi_encode())),
            Ok(Some(CREATOR.parse::<Address>().unwrap().abi_encode())),
            Ok(Some(true.abi_encode())),
            Ok(Some(false.abi_encode())),
        ];
        let seed = seed_of(CREATED, &answers, 97_800_000).unwrap();
        assert_eq!(
            seed,
            Seed {
                contract_address: CREATED.into(),
                name: "World Track Memorabilia".into(),
                symbol: "DCL-WRLDTRCKMMRBL".into(),
                creator: CREATOR.into(),
                is_approved: true,
                is_editable: false,
                read_block: 97_800_000,
            }
        );
        let mut missing = answers.clone();
        missing[2] = Ok(None);
        assert_eq!(seed_of(CREATED, &missing, 1), None);
        let mut refused = answers.clone();
        refused[4] = Err(-32005);
        assert_eq!(seed_of(CREATED, &refused, 1), None);
        assert_eq!(seed_of(CREATED, &answers[..4], 1), None);
    }

    /// A chain that answers `logs` by the groups' addresses and first
    /// topics, with one hash per block and a finalized block.
    struct Chain {
        logs: Vec<RpcLog>,
        finalized: u64,
    }

    fn header(number: u64) -> BlockHeader {
        BlockHeader {
            number,
            hash: format!("0x{number:064x}"),
            timestamp: 1_600_000_000 + 2 * number as i64,
        }
    }

    #[async_trait::async_trait]
    impl LogSource for Chain {
        async fn chain_id(&self) -> Result<Read<u64>, RpcError> {
            Ok(Read {
                value: 137,
                requests: 1,
            })
        }
        async fn head(&self) -> Result<Read<u64>, RpcError> {
            Ok(Read {
                value: self.finalized + 64,
                requests: 1,
            })
        }
        async fn finalized(&self) -> Result<Read<BlockHeader>, RpcError> {
            Ok(Read {
                value: header(self.finalized),
                requests: 1,
            })
        }
        async fn header(&self, number: u64) -> Result<Read<BlockHeader>, RpcError> {
            Ok(Read {
                value: header(number),
                requests: 1,
            })
        }
        async fn window(
            &self,
            from: u64,
            to: u64,
            groups: &[LogGroup],
            _chunk: &mut usize,
        ) -> Result<Window, RpcError> {
            let takes = |l: &RpcLog| {
                groups.iter().any(|g| {
                    g.addresses
                        .iter()
                        .any(|a| a.eq_ignore_ascii_case(&l.address))
                        && g.topics[0]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|t| t.as_str().unwrap().eq_ignore_ascii_case(&l.topics[0]))
                })
            };
            let mut logs: Vec<RpcLog> = self
                .logs
                .iter()
                .filter(|l| {
                    let b = chain_walk::log_position(l).0 as u64;
                    (from..=to).contains(&b) && takes(l)
                })
                .cloned()
                .collect();
            logs.sort_by_key(chain_walk::log_position);
            Ok(Window {
                logs,
                reached: to,
                requests: groups.len(),
                charge: groups.len(),
                portal_sends: 0,
            })
        }
        async fn block_times(&self, logs: &[RpcLog]) -> Result<Read<HashMap<i64, i64>>, RpcError> {
            let value = logs
                .iter()
                .map(|l| {
                    let b = chain_walk::log_position(l).0;
                    (b, header(b as u64).timestamp)
                })
                .collect();
            Ok(Read { value, requests: 1 })
        }
    }

    fn walk_settings() -> chain_walk::IndexSettings {
        chain_walk::IndexSettings {
            collections_enabled: true,
            start_block_matic: Some(97_012_000),
            requests_per_pass: 1_000,
            ..Default::default()
        }
    }

    async fn hint(pool: &PgPool, idx: i32, address: &str) {
        sqlx::query("INSERT INTO shop.collection_hint (network, factory, idx, address, finalized) VALUES ('matic', $1, $2, $3, true)")
            .bind(V3)
            .bind(idx)
            .bind(address)
            .execute(pool)
            .await
            .unwrap();
    }

    async fn kinds(pool: &PgPool) -> Vec<(String, i64)> {
        sqlx::query_as(
            "SELECT kind, count(*) FROM shop.collection_event WHERE network = 'matic' GROUP BY kind ORDER BY kind",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// The walk over the real logs keeps every walked topic of the hinted
    /// collections, nothing else, and a rewind drops what lies past it.
    #[tokio::test]
    async fn the_walk_keeps_the_hinted_collections_log() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        hint(&pool, 0, OLDER).await;
        hint(&pool, 1, CREATED).await;
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let out = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert_eq!(out.indexed_to, 97_895_000);
        assert_eq!(
            kinds(&pool).await,
            [
                ("add_item", 2),
                ("complete", 1),
                ("issue", 5),
                ("ownership_transferred", 2),
                ("proxy_created", 1),
                ("rescue_item", 4),
                ("set_approved", 1),
                ("set_global_manager", 1),
                ("set_global_minter", 2),
            ]
            .map(|(k, n)| (k.to_string(), n))
        );
        let (contract, item, amount, max): (String, String, String, String) = sqlx::query_as(
            "SELECT contract_address, item_id::text, amount::text, max_supply::text FROM shop.collection_event \
             WHERE network = 'matic' AND block_number = 97707994 AND log_index = 34",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (contract.as_str(), item.as_str(), max.as_str()),
            (CREATED, "1", "100")
        );
        assert_eq!(amount, U256::MAX.to_string());
        let time: i64 = sqlx::query_scalar(
            "SELECT block_time FROM shop.collection_event WHERE network = 'matic' AND kind = 'proxy_created'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(time, header(97_707_994).timestamp);

        let mut tx = pool.begin().await.unwrap();
        ix.rewind(&mut tx, 97_750_000).await.unwrap();
        tx.commit().await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            left, 11,
            "the older collection's two rows and the nine of the creation up to its approval"
        );
    }

    /// The Amoy walk reads Amoy's own factory, from the block its history
    /// starts at, and binds its cursor to Amoy's chain: a full history on
    /// 80002. The mainnet walk refuses that factory's creations.
    #[tokio::test]
    async fn the_amoy_walk_binds_a_full_history_to_amoys_chain() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let factory = AMOY.contracts[0].0;
        let from = AMOY.start_block();
        let created = "0x00000000000000000000000000000000000000c1";
        sqlx::query("INSERT INTO shop.collection_hint (network, factory, idx, address, finalized) VALUES ('matic', $1, 0, $2, true)")
            .bind(factory)
            .bind(created)
            .execute(&pool)
            .await
            .unwrap();
        let proxy = rpc_log(
            factory,
            Factory::ProxyCreated {
                _address: created.parse().unwrap(),
                _salt: B256::ZERO,
            }
            .encode_log_data(),
            from + 10,
            0,
        );
        let chain = Chain {
            logs: vec![
                proxy.clone(),
                rpc_log(
                    created,
                    Collection::SetApproved {
                        _previousValue: false,
                        _newValue: true,
                    }
                    .encode_log_data(),
                    from + 11,
                    0,
                ),
            ],
            finalized: from + 20,
        };
        let settings = chain_walk::IndexSettings {
            collections_enabled: true,
            requests_per_pass: 1_000,
            ..Default::default()
        };
        let ix = CollectionsIndex::on(AMOY, true);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        let cursor = chain_walk::cursor(&pool, INDEXER_COLLECTIONS, ChainNet::Matic)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (cursor.chain_id, cursor.full_history, cursor.start_block),
            (Some(AMOY.chain), true, from as i64)
        );
        assert_eq!(
            kinds(&pool).await,
            [("proxy_created", 1), ("set_approved", 1)].map(|(k, n)| (k.to_string(), n))
        );
        assert!(
            decode_log(POLYGON, &proxy, 1).is_err(),
            "the mainnet walk takes no creation from Amoy's factory"
        );
    }

    /// A window that walks a ProxyCreated its filter did not take commits
    /// nothing; once the factory list has it, the walk takes the creation
    /// and the collection's own logs from that window on.
    #[tokio::test]
    async fn a_collection_missing_from_the_hints_fails_its_window() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        hint(&pool, 0, OLDER).await;
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let err = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains(CREATED), "{err:#}");
        let cursor = chain_walk::cursor(&pool, INDEXER_COLLECTIONS, ChainNet::Matic)
            .await
            .unwrap()
            .unwrap();
        assert!(
            cursor.last_block < 97_707_994,
            "the window holding the creation was not committed"
        );
        assert_eq!(
            kinds(&pool).await,
            [("rescue_item", 1), ("set_global_manager", 1)].map(|(k, n)| (k.to_string(), n))
        );

        hint(&pool, 1, CREATED).await;
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        let created: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.collection_event WHERE contract_address = $1",
        )
        .bind(CREATED)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(created, 17);
    }

    /// A pass alone after a successful one takes the hints the gate added
    /// since: the index reads them again at the start of every pass.
    #[tokio::test]
    async fn a_pass_alone_takes_the_hints_added_since_the_last() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        hint(&pool, 0, OLDER).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let early = Chain {
            logs: fixture(),
            finalized: 97_700_000,
        };
        chain_walk::run_pass(&pool, &early, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        hint(&pool, 1, CREATED).await;
        let later = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        chain_walk::run_pass(&pool, &later, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        let created: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.collection_event WHERE contract_address = $1",
        )
        .bind(CREATED)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(created, 17);
    }

    /// An operator's rebuild undoes the gate's reads in flight: a token
    /// taken after the job claimed the walk again, before the rebuild's
    /// cleanup, writes nothing after it; one taken after it writes.
    #[tokio::test]
    async fn a_rebuild_refuses_creation_reads_taken_before_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        hint(&pool, 0, OLDER).await;
        hint(&pool, 1, CREATED).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        // The operator's rebuild request, as DATABASE.md gives it.
        sqlx::query(
            "UPDATE shop.chain_cursor SET rebuild_requested_at = timezone('UTC', now()), \
                    folded_block = NULL, folded_at = NULL, owner_generation = owner_generation + 1 \
             WHERE indexer = 'collections' AND network = 'matic'",
        )
        .execute(&pool)
        .await
        .unwrap();
        // A walk that rewound before: its epoch row exists already.
        sqlx::query("INSERT INTO shop.collection_walk (network, epoch) VALUES ('matic', 5)")
            .execute(&pool)
            .await
            .unwrap();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let in_flight = reads_token(&pool, ChainNet::Matic).await.unwrap();
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_event")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0, "the rebuild ran");
        let read = Seed {
            contract_address: CREATED.into(),
            name: "n".into(),
            symbol: "s".into(),
            creator: CREATOR.into(),
            is_approved: true,
            is_editable: true,
            read_block: 97_800_000,
        };
        assert_eq!(
            write_seeds(
                &pool,
                ChainNet::Matic,
                std::slice::from_ref(&read),
                &header(97_800_000).hash,
                in_flight
            )
            .await
            .unwrap(),
            0
        );
        let now = reads_token(&pool, ChainNet::Matic).await.unwrap();
        assert_eq!(
            write_seeds(
                &pool,
                ChainNet::Matic,
                &[read],
                &header(97_800_000).hash,
                now
            )
            .await
            .unwrap(),
            1
        );
    }

    /// A rewind makes the factory list rows read past it provisional: a
    /// branch that puts another collection at an index read final before
    /// gets its own read, and the window that creates that collection
    /// commits.
    #[tokio::test]
    async fn a_replacement_branch_gets_its_own_factory_list_reads() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        for (idx, address, read_block) in [(0, OLDER, 97_000_000i64), (1, CREATED, 97_750_000)] {
            sqlx::query(
                "INSERT INTO shop.collection_hint (network, factory, idx, address, finalized, read_block) \
                 VALUES ('matic', $1, $2, $3, true, $4)",
            )
            .bind(V3)
            .bind(idx)
            .bind(address)
            .bind(read_block)
            .execute(&pool)
            .await
            .unwrap();
        }
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();

        // A reorg to 97,700,000: the branch past it creates `replacement`
        // where CREATED was, at the same list index.
        let replacement = "0x00000000000000000000000000000000000000b7";
        let to = 97_700_000i64;
        let cur = chain_walk::cursor(&pool, INDEXER_COLLECTIONS, ChainNet::Matic)
            .await
            .unwrap()
            .unwrap();
        let at = header(to as u64);
        let mut tx = pool.begin().await.unwrap();
        ChainIndex::rewind(&ix, &mut tx, to).await.unwrap();
        chain_walk::rewind(
            &mut tx,
            INDEXER_COLLECTIONS,
            ChainNet::Matic,
            (cur.last_block, cur.last_block_hash.as_deref()),
            to,
            Some((at.hash.as_str(), at.timestamp)),
        )
        .await
        .unwrap();
        owner.check(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        let finals: Vec<(String, bool)> =
            sqlx::query_as("SELECT address, finalized FROM shop.collection_hint ORDER BY idx")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            finals,
            vec![(OLDER.into(), true), (CREATED.into(), false)],
            "only the row read past the rewind is read again"
        );

        let size = Factory::collectionsSizeCall {}.abi_encode();
        let mut calls = HashMap::new();
        for block in ["0x64", "latest"] {
            calls.insert(
                call_key(FACTORIES[0].0, size.clone(), block),
                word(U256::ZERO),
            );
            calls.insert(call_key(V3, size.clone(), block), word(U256::from(2)));
        }
        calls.insert(call_key(V3, nth(1), "0x64"), addr(replacement));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let refreshed = refresh_hints(POLYGON, &pool, &Rpc::at(&http, &url), &final_at(100))
            .await
            .unwrap();
        assert_eq!((refreshed.added, refreshed.remaining), (1, 0));

        let branch = Chain {
            logs: replaced(replacement),
            finalized: 97_895_000,
        };
        chain_walk::run_pass(&pool, &branch, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert_eq!(
            created_rows(&pool, replacement).await,
            vec![(replacement.to_string(), 17)]
        );
    }

    /// The fixture's logs on a branch that creates `replacement` where
    /// CREATED was: same blocks, same list index.
    fn replaced(replacement: &str) -> Vec<RpcLog> {
        let created_topic = format!("0x{:0>64}", &CREATED[2..]);
        let replacement_topic = format!("0x{:0>64}", &replacement[2..]);
        fixture()
            .into_iter()
            .map(|mut l| {
                if l.address.eq_ignore_ascii_case(CREATED) {
                    l.address = replacement.into();
                }
                for t in &mut l.topics {
                    if t.eq_ignore_ascii_case(&created_topic) {
                        *t = replacement_topic.clone();
                    }
                }
                l
            })
            .collect()
    }

    /// The walked rows of CREATED and `replacement`, per contract.
    async fn created_rows(pool: &PgPool, replacement: &str) -> Vec<(String, i64)> {
        sqlx::query_as(
            "SELECT contract_address, count(*) FROM shop.collection_event \
             WHERE contract_address IN ($1, $2) GROUP BY contract_address",
        )
        .bind(CREATED)
        .bind(replacement)
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// A V3 list row read final at `read_block` on the branch whose block
    /// there hashes to `read_hash`.
    async fn hint_read(pool: &PgPool, idx: i32, address: &str, read_block: u64, read_hash: &str) {
        sqlx::query(
            "INSERT INTO shop.collection_hint (network, factory, idx, address, finalized, read_block, read_hash) \
             VALUES ('matic', $1, $2, $3, true, $4, $5)",
        )
        .bind(V3)
        .bind(idx)
        .bind(address)
        .bind(read_block as i64)
        .bind(read_hash)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The hash of a block on a branch the chain left: never the fake
    /// chain's.
    fn left_branch() -> String {
        format!("0x{}", "ab".repeat(32))
    }

    /// The fake endpoint's answers for a gate whose finalized block is
    /// `finalized`: v2's list empty and v3's holding two collections, at
    /// that block and the latest.
    fn gate_calls(finalized: u64) -> HashMap<(String, String, String), String> {
        let at = format!("0x{finalized:x}");
        let mut calls = HashMap::new();
        calls.insert(
            ("block".to_string(), "finalized".to_string(), String::new()),
            format!("{at} {}", header(finalized).hash),
        );
        let size = Factory::collectionsSizeCall {}.abi_encode();
        for block in [at.as_str(), "latest"] {
            calls.insert(
                call_key(FACTORIES[0].0, size.clone(), block),
                word(U256::ZERO),
            );
            calls.insert(call_key(V3, size.clone(), block), word(U256::from(2)));
        }
        calls
    }

    /// A list row read final ahead of the walk is bound to the hash of the
    /// block it was read at. When the chain leaves that branch above the
    /// walk's cursor (no rewind of the walk sees it) and puts another
    /// collection at the index, the window that creates it fails until the
    /// gate finds the hash changed and reads the index again; then it
    /// commits, with no rebuild.
    #[tokio::test]
    async fn a_list_slot_changed_ahead_of_the_walk_is_read_again() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        hint_read(&pool, 0, OLDER, 97_000_000, &header(97_000_000).hash).await;
        hint_read(&pool, 1, CREATED, 97_750_000, &left_branch()).await;
        let replacement = "0x00000000000000000000000000000000000000b7";
        let branch = |finalized| Chain {
            logs: replaced(replacement),
            finalized,
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        chain_walk::run_pass(
            &pool,
            &branch(97_700_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap();
        let err = chain_walk::run_pass(
            &pool,
            &branch(97_895_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains(replacement), "{err:#}");

        let mut calls = gate_calls(97_895_000);
        calls.insert(
            call_key(V3, nth(1), &format!("0x{:x}", 97_895_000)),
            addr(replacement),
        );
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let before = reads_token(&pool, ChainNet::Matic).await.unwrap();
        assert_eq!(gate(POLYGON, &pool, &rpc, None).await.unwrap(), None);
        assert_ne!(
            reads_token(&pool, ChainNet::Matic).await.unwrap(),
            before,
            "a read in flight from the left branch is not written"
        );
        let hints: Vec<(i32, String, bool, Option<i64>, bool)> = sqlx::query_as(
            "SELECT idx, address, finalized, read_block, verified FROM shop.collection_hint ORDER BY idx, address",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            hints,
            vec![
                (0, OLDER.into(), true, Some(97_000_000), false),
                (1, replacement.into(), true, Some(97_895_000), false),
                (1, CREATED.into(), false, None, false),
            ],
            "the row whose hash holds kept (unproven: this walk lacks its full history); the left branch's read again"
        );
        chain_walk::run_pass(
            &pool,
            &branch(97_895_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            created_rows(&pool, replacement).await,
            vec![(replacement.to_string(), 17)]
        );
    }

    /// The catalogue's name for `contract`, when it has a row.
    async fn projected_name(pool: &PgPool, contract: &str) -> Option<String> {
        sqlx::query_scalar(
            "SELECT name FROM shop.collections WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(contract)
        .fetch_optional(pool)
        .await
        .unwrap()
    }

    /// `contract`'s five creation calls answering `name` at `block`.
    fn creation_answers(
        calls: &mut HashMap<(String, String, String), String>,
        contract: &str,
        block: &str,
        name: &str,
    ) {
        for (call, answer) in [
            (Collection::nameCall {}.abi_encode(), word(name.to_string())),
            (
                Collection::symbolCall {}.abi_encode(),
                word("S".to_string()),
            ),
            (Collection::creatorCall {}.abi_encode(), addr(CREATOR)),
            (Collection::isApprovedCall {}.abi_encode(), word(true)),
            (Collection::isEditableCall {}.abi_encode(), word(true)),
        ] {
            calls.insert(call_key(contract, call, block), answer);
        }
    }

    /// The final list reads go by the finalized block's hash: a list slot
    /// stored with that hash is that block's, even when the endpoint's block
    /// at that number is another branch's.
    #[tokio::test]
    async fn final_reads_are_pinned_to_the_finalized_hash() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (on_a, on_b) = (
            "0x00000000000000000000000000000000000000a1",
            "0x00000000000000000000000000000000000000b2",
        );
        let a = left_branch();
        let size = Factory::collectionsSizeCall {}.abi_encode();
        let mut calls = HashMap::new();
        calls.insert(
            ("block".to_string(), "finalized".to_string(), String::new()),
            format!("0x64 {a}"),
        );
        for block in [a.as_str(), "0x64", "latest"] {
            calls.insert(
                call_key(FACTORIES[0].0, size.clone(), block),
                word(U256::ZERO),
            );
            calls.insert(call_key(V3, size.clone(), block), word(U256::from(1)));
        }
        calls.insert(call_key(V3, nth(0), &a), addr(on_a));
        calls.insert(call_key(V3, nth(0), "0x64"), addr(on_b));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            gate(POLYGON, &pool, &Rpc::at(&http, &url), None)
                .await
                .unwrap(),
            None
        );
        let hints: Vec<(String, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT address, read_block, read_hash FROM shop.collection_hint WHERE finalized",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(hints, vec![(on_a.to_string(), Some(100), Some(a))]);
    }

    /// A creation read is taken at the walk's own cursor block, by the hash
    /// the walk stored for it, whatever the endpoint says of other blocks:
    /// with the endpoint's finalized block on branch A and the walk on
    /// branch B, the read is B's, proven as written, and the next pass
    /// publishes it. Before the walk has passed a creation there is nothing
    /// to read.
    #[tokio::test]
    async fn creation_reads_are_taken_at_the_walks_own_block() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let below = header(97_000_000).hash;
        hint_read(&pool, 0, OLDER, 97_000_000, &below).await;
        hint_read(&pool, 1, CREATED, 97_000_000, &below).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::on(POLYGON, true);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let pass = |finalized| {
            let chain = Chain {
                logs: fixture(),
                finalized,
            };
            let (pool, ix, settings, owner) = (&pool, &ix, &settings, &owner);
            async move {
                chain_walk::run_pass(pool, &chain, ix, settings, owner, None, &|_| {})
                    .await
                    .unwrap()
            }
        };
        pass(97_700_000).await;

        let a = left_branch();
        let b = format!("0x{:x}", 97_895_000);
        let mut calls = gate_calls(97_895_000);
        calls.insert(
            ("block".to_string(), "finalized".to_string(), String::new()),
            format!("{b} {a}"),
        );
        let size = Factory::collectionsSizeCall {}.abi_encode();
        calls.insert(call_key(FACTORIES[0].0, size.clone(), &a), word(U256::ZERO));
        calls.insert(call_key(V3, size, &a), word(U256::from(2)));
        creation_answers(&mut calls, CREATED, &a, "Left");
        creation_answers(&mut calls, CREATED, &b, "Kept");
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let seeds = || async {
            sqlx::query_as::<_, (String, i64, Option<String>, bool)>(
                "SELECT name, read_block, read_hash, verified FROM shop.collection_seed",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        // The walk starts late, so it never publishes: the catalogue is
        // projected here, as a publication would project it.
        let project = || async {
            super::super::collections_projection::project(
                &pool,
                &owner,
                ChainNet::Matic,
                POLYGON.chain,
                97_895_000,
            )
            .await
            .unwrap()
        };
        assert_eq!(gate(POLYGON, &pool, &rpc, None).await.unwrap(), None);
        assert_eq!(seeds().await, vec![], "nothing walked to read yet");
        let summaries: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_status")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(
            summaries, 0,
            "the status summary has a task of its own: the gate never waits for it"
        );
        pass(97_895_000).await;
        project().await;
        assert_eq!(
            projected_name(&pool, CREATED).await,
            None,
            "walked, waiting for its creation read"
        );
        assert_eq!(gate(POLYGON, &pool, &rpc, None).await.unwrap(), None);
        assert_eq!(
            seeds().await,
            vec![(
                "Kept".to_string(),
                97_895_000,
                Some(header(97_895_000).hash),
                true
            )],
            "branch B's state at the walk's block, proven as written"
        );
        pass(97_895_000).await;
        project().await;
        assert_eq!(
            projected_name(&pool, CREATED).await.as_deref(),
            Some("Kept")
        );
    }

    /// Gives the collections walk its whole history: a walk started past the
    /// index's start block (`start_block_matic`) never publishes, and the
    /// catalogue is projected only by a publication.
    async fn whole_history(pool: &PgPool) {
        sqlx::query(
            "UPDATE shop.chain_cursor SET full_history = true WHERE indexer = 'collections'",
        )
        .execute(pool)
        .await
        .unwrap();
    }

    /// `Chain`, holding a pass in its close: the pass's second head read,
    /// the close's own after the fold, waits for `release` and signals
    /// `arrived` first.
    struct Held<'a> {
        chain: &'a Chain,
        heads: std::sync::atomic::AtomicUsize,
        arrived: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl LogSource for Held<'_> {
        async fn chain_id(&self) -> Result<Read<u64>, RpcError> {
            self.chain.chain_id().await
        }
        async fn head(&self) -> Result<Read<u64>, RpcError> {
            if self.heads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                self.arrived.notify_one();
                self.release.notified().await;
            }
            self.chain.head().await
        }
        async fn finalized(&self) -> Result<Read<BlockHeader>, RpcError> {
            self.chain.finalized().await
        }
        async fn header(&self, number: u64) -> Result<Read<BlockHeader>, RpcError> {
            self.chain.header(number).await
        }
        async fn window(
            &self,
            from: u64,
            to: u64,
            groups: &[LogGroup],
            chunk: &mut usize,
        ) -> Result<Window, RpcError> {
            self.chain.window(from, to, groups, chunk).await
        }
        async fn block_times(&self, logs: &[RpcLog]) -> Result<Read<HashMap<i64, i64>>, RpcError> {
            self.chain.block_times(logs).await
        }
    }

    /// A read of the owned network while a pass closes, after its fold and
    /// before its publication (the close reads the heads in between), is
    /// served the standing publication: the projection commits with the
    /// publication, so the catalogue never stands at a fold that is not
    /// published. The publication then moves the projection with it.
    #[tokio::test]
    async fn a_read_while_a_pass_closes_is_served_the_standing_publication() {
        use crate::market::catalogue::{self, Access, Purpose};
        use crate::market::graph::Network;
        use crate::market::mirrors::Mirror;
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let below = header(97_000_000).hash;
        hint_read(&pool, 0, OLDER, 97_000_000, &below).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::on(POLYGON, true);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let first = Chain {
            logs: fixture(),
            finalized: 97_700_000,
        };
        // The walk starts late (`start_block_matic`): it is given its whole
        // history, so its passes publish.
        let earlier = Chain {
            logs: fixture(),
            finalized: 97_600_000,
        };
        let bounded = std::time::Duration::from_secs(30);
        tokio::time::timeout(
            bounded,
            chain_walk::run_pass(&pool, &earlier, &ix, &settings, &owner, None, &|_| {}),
        )
        .await
        .expect("the earlier pass ends")
        .unwrap();
        whole_history(&pool).await;
        let out = tokio::time::timeout(
            bounded,
            chain_walk::run_pass(&pool, &first, &ix, &settings, &owner, None, &|_| {}),
        )
        .await
        .expect("the first publishing pass ends")
        .unwrap();
        assert!(out.published, "{out:?}");
        let state =
            crate::market::tests::support::state_with_empty_readers(Some(pool.clone())).await;
        let read = || async {
            catalogue::begin(
                &state,
                Purpose::Describe,
                &[Mirror::Items],
                Some(Network::Matic),
                Access::ReadOnly,
            )
            .await
            .map(|r| r.key())
            .map_err(|r| r.status())
        };

        let standing = read().await.expect("the first publication serves");
        let marks = || async {
            sqlx::query_as::<_, (Option<i64>, Option<i64>)>(
                "SELECT p.projected_through, c.folded_block FROM shop.collection_projection p \
                 JOIN shop.chain_cursor c ON c.indexer = 'collections' AND c.network = p.network \
                 WHERE p.network = 'matic'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        assert_eq!(marks().await, (Some(97_700_000), Some(97_700_000)));

        // Short of the next collection the fixture creates (at 97,707,994),
        // which only the factory lists' gate can admit.
        let second = Chain {
            logs: fixture(),
            finalized: 97_705_000,
        };
        let held = Held {
            chain: &second,
            heads: Default::default(),
            arrived: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        };
        let pass = tokio::time::timeout(
            bounded,
            chain_walk::run_pass(&pool, &held, &ix, &settings, &owner, None, &|_| {}),
        );
        let during = async {
            tokio::time::timeout(bounded, held.arrived.notified())
                .await
                .expect("the pass reaches its close");
            let folded_through: Option<i64> = sqlx::query_scalar(
                "SELECT fold_through FROM shop.chain_cursor WHERE indexer = 'collections' AND network = 'matic'",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            let seen = (folded_through, marks().await, read().await);
            held.release.notify_one();
            seen
        };
        let (passed, (folded_through, during_marks, during_read)) = tokio::join!(pass, during);
        passed.expect("the held pass ends").unwrap();
        assert_eq!(folded_through, Some(97_705_000), "held after the fold");
        assert_eq!(
            during_marks,
            (Some(97_700_000), Some(97_700_000)),
            "the projection waits for the publication"
        );
        assert_eq!(during_read, Ok(standing), "the standing publication serves");
        assert_eq!(
            marks().await,
            (Some(97_705_000), Some(97_705_000)),
            "published together"
        );
    }

    /// A projecting walk with its whole history, published at 97,700,000:
    /// short of the collection the fixture creates at 97,707,994, whose
    /// factory list row is read, so the next pass walks the creation.
    async fn published_before_the_creation(
        pool: &PgPool,
        ix: &CollectionsIndex,
        settings: &chain_walk::IndexSettings,
        owner: &Owner,
    ) {
        let below = header(97_000_000).hash;
        hint_read(pool, 0, OLDER, 97_000_000, &below).await;
        hint_read(pool, 1, CREATED, 97_000_000, &below).await;
        // The walk starts late (`start_block_matic`): it is given its whole
        // history, so its passes publish.
        for (finalized, publishes) in [(97_600_000, false), (97_700_000, true)] {
            if publishes {
                whole_history(pool).await;
            }
            let chain = Chain {
                logs: fixture(),
                finalized,
            };
            let out = chain_walk::run_pass(pool, &chain, ix, settings, owner, None, &|_| {})
                .await
                .unwrap();
            assert_eq!(out.published, publishes, "{out:?}");
        }
    }

    /// The projection's block and pending count, the published fold and the
    /// walked block.
    async fn standing(pool: &PgPool) -> (Option<i64>, i32, Option<i64>, i64) {
        sqlx::query_as(
            "SELECT p.projected_through, p.pending, c.folded_block, c.last_block \
             FROM shop.collection_projection p \
             JOIN shop.chain_cursor c ON c.indexer = 'collections' AND c.network = p.network \
             WHERE p.network = 'matic'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// A priced read of Polygon's catalogue through the shop's gate, as the
    /// in-world feeds open it: the publication it is served, or the status
    /// of the answer it is refused with.
    async fn priced_read(pool: &PgPool) -> Result<String, u16> {
        use crate::market::catalogue::{self, Access, Purpose};
        use crate::market::graph::Network;
        use crate::market::mirrors::Mirror;
        let state =
            crate::market::tests::support::state_with_empty_readers(Some(pool.clone())).await;
        catalogue::begin(
            &state,
            Purpose::Priced,
            &[Mirror::Items],
            Some(Network::Matic),
            Access::ReadOnly,
        )
        .await
        .map(|r| r.key())
        .map_err(|r| r.status().as_u16())
    }

    /// The pass that walks a collection's `ProxyCreated` takes its creation
    /// read before it publishes: the publication carries no pending
    /// collection, the catalogue has the collection's row, and a priced read
    /// right after the pass is served, with no refusal in between.
    #[tokio::test]
    async fn a_pass_that_walks_a_creation_publishes_it_with_its_read() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let mut calls = HashMap::new();
        creation_answers(&mut calls, CREATED, &format!("0x{:x}", 97_895_000), "Kept");
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            seen.clone(),
        )
        .await;
        let settings = walk_settings();
        let ix =
            CollectionsIndex::on(POLYGON, true).reading(crate::http::Outbound::for_tests(), url);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_before_the_creation(&pool, &ix, &settings, &owner).await;
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "nothing walked to read before the creation"
        );
        let standing_key = priced_read(&pool)
            .await
            .expect("the first publication serves");
        assert!(
            standing_key.contains("matic:index@97700000#"),
            "{standing_key}"
        );

        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let out = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            seen.load(std::sync::atomic::Ordering::SeqCst),
            5,
            "the creation's five calls, read once by the pass"
        );
        assert_eq!(
            standing(&pool).await,
            (Some(97_895_000), 0, Some(97_895_000), 97_895_000),
            "published with the creation read: nothing pending"
        );
        assert_eq!(
            projected_name(&pool, CREATED).await.as_deref(),
            Some("Kept")
        );
        let key = priced_read(&pool)
            .await
            .expect("the new publication serves");
        assert!(key.contains("matic:index@97895000#"), "{key}");
    }

    /// An endpoint that takes connections and never answers.
    async fn silent_rpc() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                held.push(socket);
            }
        });
        format!("http://{addr}")
    }

    /// A creation read that fails or times out inside the pass withdraws
    /// nothing: the fold is not published, the standing publication (and the
    /// catalogue it projected) keeps serving priced reads, and the next pass
    /// whose read succeeds publishes the collection with nothing pending.
    #[tokio::test]
    async fn a_creation_read_that_fails_keeps_the_standing_publication() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let at = format!("0x{:x}", 97_895_000);
        let mut refusing = HashMap::new();
        for call in [
            Collection::nameCall {}.abi_encode(),
            Collection::symbolCall {}.abi_encode(),
            Collection::creatorCall {}.abi_encode(),
            Collection::isApprovedCall {}.abi_encode(),
            Collection::isEditableCall {}.abi_encode(),
        ] {
            refusing.insert(call_key(CREATED, call, &at), "error:-32000".to_string());
        }
        let answers = Arc::new(std::sync::Mutex::new(refusing));
        let url = fake_rpc(answers.clone(), Batches::Upto(100), Arc::default()).await;
        let http = crate::http::Outbound::for_tests();
        let settings = walk_settings();
        let ix = CollectionsIndex::on(POLYGON, true).reading(http.clone(), url);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_before_the_creation(&pool, &ix, &settings, &owner).await;
        let standing_key = priced_read(&pool)
            .await
            .expect("the first publication serves");
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let kept = (Some(97_700_000), 0, Some(97_700_000), 97_895_000);

        let out = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(!out.published, "{out:?}");
        assert_eq!(
            standing(&pool).await,
            kept,
            "refused: walked on, the standing publication kept"
        );
        assert_eq!(projected_name(&pool, CREATED).await, None);
        assert_eq!(
            priced_read(&pool).await,
            Ok(standing_key.clone()),
            "the standing publication serves"
        );

        let silent = CollectionsIndex::on(POLYGON, true)
            .reading(http.clone(), silent_rpc().await)
            .reading_within(std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            chain_walk::run_pass(&pool, &chain, &silent, &settings, &owner, None, &|_| {}),
        )
        .await
        .expect("a read that never answers is cut at its timeout")
        .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert!(!out.published, "{out:?}");
        assert_eq!(standing(&pool).await, kept, "timed out: kept");
        assert_eq!(priced_read(&pool).await, Ok(standing_key));

        creation_answers(&mut answers.lock().unwrap(), CREATED, &at, "Kept");
        let out = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            standing(&pool).await,
            (Some(97_895_000), 0, Some(97_895_000), 97_895_000)
        );
        assert_eq!(
            projected_name(&pool, CREATED).await.as_deref(),
            Some("Kept")
        );
        let key = priced_read(&pool)
            .await
            .expect("the new publication serves");
        assert!(key.contains("matic:index@97895000#"), "{key}");
    }

    /// `Chain`, read through an endpoint whose nodes disagree: every finalized
    /// read after the first answers `behind` blocks lower, the head reads
    /// `ahead` blocks past the chain's, and the header at `other_at` answers
    /// another hash on its first `other_reads` reads.
    struct Skewed<'a> {
        chain: &'a Chain,
        behind: u64,
        ahead: u64,
        other_at: Option<u64>,
        other_reads: usize,
        finalized_reads: std::sync::atomic::AtomicUsize,
        header_reads: std::sync::atomic::AtomicUsize,
    }

    impl<'a> Skewed<'a> {
        fn new(chain: &'a Chain) -> Self {
            Self {
                chain,
                behind: 0,
                ahead: 0,
                other_at: None,
                other_reads: 0,
                finalized_reads: Default::default(),
                header_reads: Default::default(),
            }
        }
    }

    #[async_trait::async_trait]
    impl LogSource for Skewed<'_> {
        async fn chain_id(&self) -> Result<Read<u64>, RpcError> {
            self.chain.chain_id().await
        }
        async fn head(&self) -> Result<Read<u64>, RpcError> {
            let head = self.chain.head().await?;
            Ok(Read {
                value: head.value + self.ahead,
                requests: head.requests,
            })
        }
        async fn finalized(&self) -> Result<Read<BlockHeader>, RpcError> {
            let first = self
                .finalized_reads
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0;
            let number = if first {
                self.chain.finalized
            } else {
                self.chain.finalized - self.behind
            };
            Ok(Read {
                value: header(number),
                requests: 1,
            })
        }
        async fn header(&self, number: u64) -> Result<Read<BlockHeader>, RpcError> {
            if self.other_at == Some(number)
                && self
                    .header_reads
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    < self.other_reads
            {
                return Ok(Read {
                    value: BlockHeader {
                        hash: format!("0x{:064x}", u64::MAX - number),
                        ..header(number)
                    },
                    requests: 1,
                });
            }
            self.chain.header(number).await
        }
        async fn window(
            &self,
            from: u64,
            to: u64,
            groups: &[LogGroup],
            chunk: &mut usize,
        ) -> Result<Window, RpcError> {
            self.chain.window(from, to, groups, chunk).await
        }
        async fn block_times(&self, logs: &[RpcLog]) -> Result<Read<HashMap<i64, i64>>, RpcError> {
            self.chain.block_times(logs).await
        }
    }

    /// A walk with its whole history, published at 97,700,000, short of the
    /// collection the fixture creates (no gate runs here).
    async fn published_walk(
        pool: &PgPool,
        ix: &CollectionsIndex,
        settings: &chain_walk::IndexSettings,
        owner: &Owner,
    ) {
        let below = header(97_000_000).hash;
        hint_read(pool, 0, OLDER, 97_000_000, &below).await;
        for (finalized, publishes) in [(97_600_000, false), (97_700_000, true)] {
            if publishes {
                whole_history(pool).await;
            }
            let chain = Chain {
                logs: fixture(),
                finalized,
            };
            let out = chain_walk::run_pass(pool, &chain, ix, settings, owner, None, &|_| {})
                .await
                .unwrap();
            assert_eq!(out.published, publishes, "{out:?}");
        }
    }

    /// The cursor's published fold, its last block and whether it diverged.
    async fn publication(pool: &PgPool) -> (Option<i64>, i64, bool) {
        sqlx::query_as(
            "SELECT folded_block, last_block, diverged_at IS NOT NULL FROM shop.chain_cursor \
             WHERE indexer = 'collections' AND network = 'matic'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// The close publishes against the higher of the pass's safe head and its
    /// read after the fold: a node behind answering that read (Polygon's
    /// finalized block never goes back) withdraws nothing. A head too far
    /// past the fold still withdraws the publication.
    #[tokio::test]
    async fn a_lower_safe_head_after_the_fold_withdraws_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_walk(&pool, &ix, &settings, &owner).await;

        let chain = Chain {
            logs: fixture(),
            finalized: 97_702_000,
        };
        let behind = Skewed {
            behind: 30,
            ..Skewed::new(&chain)
        };
        let out = chain_walk::run_pass(&pool, &behind, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            publication(&pool).await,
            (Some(97_702_000), 97_702_000, false)
        );

        let chain = Chain {
            logs: fixture(),
            finalized: 97_704_000,
        };
        let far = Skewed {
            ahead: 200,
            ..Skewed::new(&chain)
        };
        let out = chain_walk::run_pass(&pool, &far, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(!out.published, "{out:?}");
        assert_eq!(
            publication(&pool).await,
            (None, 97_704_000, false),
            "264 blocks behind the head: withdrawn"
        );
    }

    /// One read of the cursor block on another hash withdraws nothing when a
    /// fresh read answers the stored one; two in a row withdraw the
    /// publication and recover, as a reorg past the confirmation depth does.
    #[tokio::test]
    async fn one_read_of_another_hash_at_the_cursor_withdraws_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_walk(&pool, &ix, &settings, &owner).await;

        let chain = Chain {
            logs: fixture(),
            finalized: 97_702_000,
        };
        let once = Skewed {
            other_at: Some(97_700_000),
            other_reads: 1,
            ..Skewed::new(&chain)
        };
        let out = chain_walk::run_pass(&pool, &once, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            publication(&pool).await,
            (Some(97_702_000), 97_702_000, false)
        );

        let chain = Chain {
            logs: fixture(),
            finalized: 97_704_000,
        };
        let twice = Skewed {
            other_at: Some(97_702_000),
            other_reads: 2,
            ..Skewed::new(&chain)
        };
        let out = chain_walk::run_pass(&pool, &twice, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(!out.published, "{out:?}");
        let (folded, last, _) = publication(&pool).await;
        assert_eq!(folded, None, "withdrawn");
        assert!(last < 97_702_000, "recovered below the cursor: {last}");
    }

    /// A publication at REPEATABLE READ whose projection writes a collection
    /// while another writer holds Polygon's missing-watch fence (a watch
    /// deleted, not committed) fails its close as a serialization failure and
    /// keeps the standing publication; the next pass publishes, and the
    /// missing-watch set stays the anti-join.
    #[tokio::test]
    async fn a_publish_at_repeatable_read_retries_past_the_watch_fence() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let mut calls = HashMap::new();
        creation_answers(&mut calls, CREATED, &format!("0x{:x}", 97_895_000), "Kept");
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let settings = walk_settings();
        let ix =
            CollectionsIndex::on(POLYGON, true).reading(crate::http::Outbound::for_tests(), url);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_before_the_creation(&pool, &ix, &settings, &owner).await;
        let watched = "0x00000000000000000000000000000000000000e1";
        sqlx::query("INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', $1, 1)")
            .bind(watched)
            .execute(&pool)
            .await
            .unwrap();
        let mut held = pool.begin().await.unwrap();
        sqlx::query("DELETE FROM shop.nft_contract WHERE contract_address = $1")
            .bind(watched)
            .execute(&mut *held)
            .await
            .unwrap();
        let repeatable = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(
                (*pool.connect_options())
                    .clone()
                    .options([("default_transaction_isolation", "repeatable read")]),
            )
            .await
            .unwrap();
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let pass = chain_walk::run_pass(&repeatable, &chain, &ix, &settings, &owner, None, &|_| {});
        let release = async {
            let wait = async {
                loop {
                    let n: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() AND wait_event_type = 'Lock'",
                    )
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    if n > 0 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), wait)
                .await
                .expect("the publication waits on the fence");
            held.commit().await.unwrap();
        };
        let (failed, ()) = tokio::join!(pass, release);
        let err = failed.unwrap_err();
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<sqlx::Error>()
                .and_then(|e| e.as_database_error())
                .and_then(|d| d.code())
                .is_some_and(|code| code == "40001")),
            "{err:#}"
        );
        assert_eq!(
            standing(&pool).await,
            (Some(97_700_000), 0, Some(97_700_000), 97_895_000),
            "the standing publication is kept"
        );
        let out = chain_walk::run_pass(&repeatable, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            projected_name(&pool, CREATED).await.as_deref(),
            Some("Kept")
        );
        let (set, live): (Vec<String>, Vec<String>) = (
            sqlx::query_scalar("SELECT contract_address::text FROM shop.nft_watch_missing ORDER BY 1")
                .fetch_all(&pool)
                .await
                .unwrap(),
            sqlx::query_scalar(
                "SELECT c.contract_address::text FROM shop.collections c WHERE NOT EXISTS ( \
                     SELECT 1 FROM shop.nft_contract k WHERE k.network = c.network AND k.contract_address = c.contract_address) \
                 ORDER BY 1",
            )
            .fetch_all(&pool)
            .await
            .unwrap(),
        );
        assert_eq!(set, live);
        assert!(set.contains(&CREATED.to_string()), "{set:?}");
        repeatable.close().await;
    }

    /// A pass whose window writes a factory creation, or whose publication
    /// writes the catalogue row it projects, while another writer holds the
    /// store-sale Issue fence (`shop.claim_store_sale_issue_fence`) fails at
    /// once (lock_not_available) and keeps the standing publication; the next
    /// pass, from the same block, publishes.
    #[tokio::test]
    async fn a_pass_retries_past_a_held_store_fence() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let mut calls = HashMap::new();
        creation_answers(&mut calls, CREATED, &format!("0x{:x}", 97_895_000), "Kept");
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let settings = walk_settings();
        let ix =
            CollectionsIndex::on(POLYGON, true).reading(crate::http::Outbound::for_tests(), url);
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        published_before_the_creation(&pool, &ix, &settings, &owner).await;
        let before = standing(&pool).await;
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
            .execute(&mut *held)
            .await
            .unwrap();
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        let err = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap_err();
        assert!(
            err.chain().any(|c| c
                .downcast_ref::<sqlx::Error>()
                .and_then(|e| e.as_database_error())
                .and_then(|d| d.code())
                .is_some_and(|code| code == "55P03")),
            "{err:#}"
        );
        let failed = standing(&pool).await;
        assert_eq!(
            (failed.0, failed.1, failed.2),
            (before.0, before.1, before.2),
            "the standing publication is kept"
        );
        assert_eq!(projected_name(&pool, CREATED).await, None);
        held.commit().await.unwrap();
        let out = chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        assert!(out.published, "{out:?}");
        assert_eq!(
            projected_name(&pool, CREATED).await.as_deref(),
            Some("Kept")
        );
        let generation: i64 =
            sqlx::query_scalar("SELECT generation FROM shop.store_sale_issue_fence")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            generation >= 2,
            "the held claim and the retry's: {generation}"
        );
    }

    #[tokio::test]
    async fn pending_factory_hint_index_upgrades_without_changing_hints() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::raw_sql(
            "DROP INDEX shop.collection_hint_pending_proof_idx;
             INSERT INTO shop.collection_hint(network, factory, idx, address, finalized, verified)
             VALUES ('matic','f',0,'a',true,false), ('matic','f',1,'b',true,true)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let read_hints = "SELECT to_jsonb(h) FROM shop.collection_hint h ORDER BY network, address";
        let before: Vec<Value> = sqlx::query_scalar(read_hints)
            .fetch_all(&pool)
            .await
            .unwrap();
        let raw_index: i64 =
            sqlx::query_scalar("SELECT 'shop.collection_hint_pending_idx'::regclass::oid::bigint")
                .fetch_one(&pool)
                .await
                .unwrap();
        let index = crate::db::schema_migrate::Object::Index(
            "shop.collection_hint_pending_proof_idx".into(),
        );
        for should_create in [true, false] {
            let migration = crate::db::schema_migrate::migrate(
                &pool,
                crate::db::SCHEMA_SQL,
                crate::db::MIGRATIONS_SQL,
            )
            .await
            .unwrap();
            assert_eq!(migration.created.contains(&index), should_create);
            let (valid, keys, predicate): (bool, String, String) = sqlx::query_as(
                "SELECT indisvalid, pg_get_indexdef(indexrelid), pg_get_expr(indpred, indrelid)
                 FROM pg_index WHERE indexrelid='shop.collection_hint_pending_proof_idx'::regclass AND 'shop.collection_hint_pending_idx'::regclass::oid::bigint = $1",
            )
            .bind(raw_index)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(valid && keys.contains("collection_hint_proof_height(read_hash, read_block)"));
            assert_eq!(predicate, "((finalized IS TRUE) AND (verified IS FALSE))");
            let after: Vec<Value> = sqlx::query_scalar(read_hints)
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(before, after);
        }
    }

    #[tokio::test]
    async fn guarded_factory_hint_proofs_match_the_ranked_log() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::raw_sql(
            "INSERT INTO shop.collection_event(network,block_number,log_index,block_time,kind,account,contract_address)
             VALUES ('matic',10,1,1,'proxy_created','f','a'), ('matic',20,1,1,'proxy_created','f','b'),
                    ('matic',20,2,1,'proxy_created','f','c'), ('matic',40,1,1,'proxy_created','f','d'),
                    ('matic',50,1,1,'proxy_created','f','e'), ('matic',10,2,1,'proxy_created','g','other')",
        ).execute(&pool).await.unwrap();
        let url = fake_rpc(Arc::default(), Batches::Upto(100), Arc::default()).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(revalidate_reads(&pool, &rpc, 0).await.unwrap(), 0);
        for full in [None, Some(false), Some(true)] {
            if let Some(full) = full {
                sqlx::query("INSERT INTO shop.chain_cursor(indexer, network, start_block, last_block, full_history)
                             VALUES ('collections','matic',0,100,$1) ON CONFLICT (indexer,network)
                             DO UPDATE SET full_history=EXCLUDED.full_history")
                    .bind(full).execute(&pool).await.unwrap();
            }
            sqlx::raw_sql(
                "DELETE FROM shop.collection_hint;
                 INSERT INTO shop.collection_hint(network,factory,idx,address,finalized,verified,read_block,read_hash)
                 VALUES ('matic','f',0,'a',true,false,NULL,NULL), ('matic','f',1,'b',true,false,20,'seen'),
                        ('matic','f',2,'c',true,false,19,'early'), ('matic','f',3,'d',true,false,40,NULL),
                        ('matic','f',4,'e',true,false,NULL,'kept'), ('matic','g',0,'wrong',true,false,30,'seen'),
                        ('matic','f',5,'later',true,false,101,'future'), ('matic','f',6,'missing',true,false,NULL,NULL),
                        ('matic','f',7,'provisional',false,false,NULL,NULL), ('matic','f',8,'verified',true,true,15,'seen'),
                        ('ethereum','f',0,'a',true,false,NULL,NULL)",
            ).execute(&pool).await.unwrap();
            let mut reference = pool.begin().await.unwrap();
            // Rank the whole log without a pending-hint guard, as the original proof did.
            sqlx::raw_sql(
                "CREATE TEMP TABLE expected ON COMMIT DROP AS
                 WITH slots AS (
                     SELECT network, account AS factory, contract_address AS address, block_number,
                            row_number() OVER (PARTITION BY network, account ORDER BY block_number, log_index)-1 AS idx
                     FROM shop.collection_event WHERE kind='proxy_created'),
                 proofs AS (
                     SELECT h.*, h.read_hash IS NULL OR h.read_block IS NULL AS legacy,
                            c.last_block AS walked, s.block_number AS created
                     FROM shop.collection_hint h
                     LEFT JOIN shop.chain_cursor c ON c.network=h.network AND c.indexer='collections' AND c.full_history
                     LEFT JOIN slots s ON (s.network,s.factory,s.address,s.idx)=(h.network,h.factory,h.address,h.idx)),
                 decisions AS (
                     SELECT *, network='matic' AND finalized AND NOT verified
                                  AND (legacy OR COALESCE(read_block<=walked,false)) AS pending,
                            walked IS NOT NULL AND created IS NOT NULL AND (legacy OR created<=read_block) AS proven
                     FROM proofs)
                 SELECT network, factory, idx, address, CASE WHEN pending THEN proven ELSE finalized END AS finalized,
                        CASE WHEN pending AND NOT proven THEN NULL WHEN pending AND legacy THEN created ELSE read_block END AS read_block,
                        CASE WHEN pending AND NOT proven THEN NULL ELSE read_hash END AS read_hash,
                        CASE WHEN pending THEN proven ELSE verified END AS verified
                 FROM decisions",
            ).execute(&mut *reference).await.unwrap();
            let demoted: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM expected e JOIN shop.collection_hint h USING(network,address)
                                                   WHERE h.finalized AND NOT e.finalized",
            )
            .fetch_one(&mut *reference)
            .await
            .unwrap();
            assert_eq!(
                revalidate_reads(&pool, &rpc, 0).await.unwrap(),
                usize::try_from(demoted).unwrap()
            );
            let differences: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM ((TABLE expected EXCEPT ALL TABLE shop.collection_hint)
                          UNION ALL (TABLE shop.collection_hint EXCEPT ALL TABLE expected)) diff",
            )
            .fetch_one(&mut *reference)
            .await
            .unwrap();
            assert_eq!(differences, 0);
            reference.commit().await.unwrap();
            assert_eq!(revalidate_reads(&pool, &rpc, 0).await.unwrap(), 0);
        }
    }

    /// A list row at or below the cursor of a walk with its full history is
    /// decided by the walk's own log, with no header asked: the row of a
    /// collection the walk created by that height is proven, the row of one
    /// it never created there is undone.
    #[tokio::test]
    async fn the_walk_decides_the_list_rows_it_has_passed() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let elsewhere = "0x00000000000000000000000000000000000000e9";
        let read_at = 97_800_000u64;
        // CREATED is the first collection V3 created in this walk's log.
        hint_read(&pool, 0, CREATED, read_at, &left_branch()).await;
        hint_read(&pool, 1, elsewhere, read_at, &left_branch()).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        // As a walk from the factories' deployment holds it.
        sqlx::query(
            "UPDATE shop.chain_cursor SET full_history = true WHERE indexer = 'collections' AND network = 'matic'",
        )
        .execute(&pool)
        .await
        .unwrap();
        // A header asked at that height would fail the check.
        let mut calls = HashMap::new();
        calls.insert(
            ("block".to_string(), format!("0x{read_at:x}"), String::new()),
            "null".to_string(),
        );
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let before = reads_token(&pool, ChainNet::Matic).await.unwrap();
        assert_eq!(
            revalidate_reads(&pool, &rpc, HEIGHTS_PER_GATE)
                .await
                .unwrap(),
            1
        );
        assert_ne!(reads_token(&pool, ChainNet::Matic).await.unwrap(), before);
        let rows: Vec<(String, bool, bool)> = sqlx::query_as(
            "SELECT address, finalized, verified FROM shop.collection_hint ORDER BY idx",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (CREATED.to_string(), true, true),
                (elsewhere.to_string(), false, false)
            ]
        );
    }

    /// A list row written before reads kept their block (by an index
    /// already published) needs no read where a full-history walk holds its
    /// exact slot: it is proven, with the creation's block as its height, so
    /// the published walk does not wait for its lists to be read again. One
    /// the walk does not hold is undone, to be read again.
    #[tokio::test]
    async fn legacy_list_rows_the_walk_holds_need_no_read() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let elsewhere = "0x00000000000000000000000000000000000000e9";
        hint(&pool, 0, CREATED).await;
        hint(&pool, 1, elsewhere).await;
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        let chain = Chain {
            logs: fixture(),
            finalized: 97_895_000,
        };
        chain_walk::run_pass(&pool, &chain, &ix, &settings, &owner, None, &|_| {})
            .await
            .unwrap();
        // As a walk from the factories' deployment holds it: here CREATED is
        // V3's first collection.
        sqlx::query(
            "UPDATE shop.chain_cursor SET full_history = true WHERE indexer = 'collections' AND network = 'matic'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let url = fake_rpc(Arc::default(), Batches::Upto(100), Arc::default()).await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            revalidate_reads(&pool, &Rpc::at(&http, &url), HEIGHTS_PER_GATE)
                .await
                .unwrap(),
            1
        );
        let rows: Vec<(String, bool, bool, Option<i64>)> = sqlx::query_as(
            "SELECT address, finalized, verified, read_block FROM shop.collection_hint ORDER BY idx",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            rows,
            vec![
                (CREATED.to_string(), true, true, Some(97_707_994)),
                (elsewhere.to_string(), false, false, None)
            ]
        );
        let mut tx = pool.begin().await.unwrap();
        ix.rewind(&mut tx, 97_707_993).await.unwrap();
        tx.commit().await.unwrap();
        let after_rewind: (bool, bool, Option<i64>) = sqlx::query_as(
            "SELECT finalized, verified, read_block FROM shop.collection_hint WHERE address = $1",
        )
        .bind(CREATED)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(after_rewind, (false, false, None));
    }

    /// With CREATE2 an address keeps its identity on a branch that created
    /// it in another order, so the walk's own order of a factory's
    /// `ProxyCreated` decides each slot. Branch A listed [Z, X]; the walked
    /// branch created X, then Y. Y's window fails until the gate undoes the
    /// rows read on A and reads the slots again as (0, X) and (1, Y); then it
    /// commits, with no rebuild.
    #[tokio::test]
    async fn a_changed_creation_order_is_read_into_the_walks_slots() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (z, y) = (
            "0x00000000000000000000000000000000000000a7",
            "0x00000000000000000000000000000000000000b8",
        );
        let read_at = 97_800_000u64;
        hint_read(&pool, 0, z, read_at, &left_branch()).await;
        hint_read(&pool, 1, CREATED, read_at, &left_branch()).await;
        // The walked branch: the fixture's creation of CREATED by V3 at
        // 97,707,994, then V3's creation of Y.
        let mut logs = fixture();
        logs.push(rpc_log(
            V3,
            Factory::ProxyCreated {
                _address: y.parse().unwrap(),
                _salt: B256::ZERO,
            }
            .encode_log_data(),
            97_810_000,
            0,
        ));
        let branch = |finalized| Chain {
            logs: logs.clone(),
            finalized,
        };
        let settings = walk_settings();
        let ix = CollectionsIndex::new();
        let owner = chain_walk::test_owner(&pool, &ix, &settings).await;
        chain_walk::run_pass(
            &pool,
            &branch(97_800_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap();
        // As a walk from the factories' deployment holds it: here CREATED is
        // V3's first collection.
        sqlx::query(
            "UPDATE shop.chain_cursor SET full_history = true WHERE indexer = 'collections' AND network = 'matic'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let err = chain_walk::run_pass(
            &pool,
            &branch(97_895_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains(y), "{err:#}");

        let at = format!("0x{:x}", 97_895_000);
        let mut calls = gate_calls(97_895_000);
        calls.insert(call_key(V3, nth(0), &at), addr(CREATED));
        calls.insert(call_key(V3, nth(1), &at), addr(y));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            gate(POLYGON, &pool, &Rpc::at(&http, &url), None)
                .await
                .unwrap(),
            None
        );
        let finals: Vec<(i32, String)> = sqlx::query_as(
            "SELECT idx, address FROM shop.collection_hint WHERE finalized ORDER BY idx",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(finals, vec![(0, CREATED.to_string()), (1, y.to_string())]);
        chain_walk::run_pass(
            &pool,
            &branch(97_895_000),
            &ix,
            &settings,
            &owner,
            None,
            &|_| {},
        )
        .await
        .unwrap();
        let walked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.collection_event WHERE kind = 'proxy_created' AND contract_address = $1",
        )
        .bind(y)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(walked, 1, "Y's window committed");
    }

    /// An endpoint that takes no batches still has its headers read, one
    /// request each, attempt after attempt; a list row with no hash to check
    /// is undone without asking for its block, even one the endpoint does
    /// not serve.
    #[tokio::test]
    async fn the_gate_checks_reads_on_an_endpoint_without_batches() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (a, b, c, legacy) = (
            "0x00000000000000000000000000000000000000a1",
            "0x00000000000000000000000000000000000000b2",
            "0x00000000000000000000000000000000000000c3",
            "0x00000000000000000000000000000000000000d4",
        );
        hint_read(&pool, 0, a, 100, &header(100).hash).await;
        hint_read(&pool, 1, b, 100, &left_branch()).await;
        sqlx::query(
            "INSERT INTO shop.collection_hint (network, factory, idx, address, finalized, read_block) \
             VALUES ('matic', $1, 2, $2, true, 7)",
        )
        .bind(V3)
        .bind(legacy)
        .execute(&pool)
        .await
        .unwrap();
        let mut calls = gate_calls(100);
        calls.insert(
            ("block".to_string(), "0x7".to_string(), String::new()),
            "null".into(),
        );
        calls.insert(call_key(V3, nth(1), "0x64"), addr(c));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::BadRequest,
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let state = || async {
            sqlx::query_as::<_, (String, bool, Option<String>)>(
                "SELECT address, finalized, read_hash FROM shop.collection_hint ORDER BY idx, address",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let expected = vec![
            (a.to_string(), true, Some(header(100).hash)),
            (b.to_string(), false, None),
            (c.to_string(), true, Some(header(100).hash)),
            (legacy.to_string(), false, None),
        ];
        for attempt in 0..2 {
            assert_eq!(
                gate(POLYGON, &pool, &rpc, None).await.unwrap(),
                None,
                "attempt {attempt}"
            );
            assert_eq!(state().await, expected, "attempt {attempt}");
        }
    }

    /// The heights checked in one attempt are bounded, and the next attempt
    /// goes on where the last stopped, so a changed block past the bound is
    /// still found.
    #[tokio::test]
    async fn the_heights_checked_go_round_in_turn() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let addresses = [
            "0x00000000000000000000000000000000000000a1",
            "0x00000000000000000000000000000000000000b2",
            "0x00000000000000000000000000000000000000c3",
        ];
        hint_read(&pool, 0, addresses[0], 10, &header(10).hash).await;
        hint_read(&pool, 1, addresses[1], 20, &header(20).hash).await;
        hint_read(&pool, 2, addresses[2], 30, &left_branch()).await;
        let url = fake_rpc(Arc::default(), Batches::Upto(100), Arc::default()).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(revalidate_reads(&pool, &rpc, 2).await.unwrap(), 0);
        assert_eq!(
            revalidate_reads(&pool, &rpc, 2).await.unwrap(),
            1,
            "30, then 10 again"
        );
        let finals: Vec<String> = sqlx::query_scalar(
            "SELECT address FROM shop.collection_hint WHERE finalized ORDER BY idx",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(finals, addresses[..2].to_vec());
    }

    /// How the fake endpoint takes a JSON-RPC batch.
    #[derive(Clone, Copy, Debug)]
    enum Batches {
        /// Up to this many calls; a 413 past it.
        Upto(usize),
        /// None: an error object, with a 200 (an endpoint that takes none).
        Refused,
        /// None: a 400 (plain requests only).
        BadRequest,
        /// Up to this many calls; past it, geth's answer: one -32600 error
        /// with the first request's id.
        Geth(usize),
    }

    /// The fake endpoint's `eth_call` answers by (to, data hex, block): a
    /// hex result, or `error:<code>` for a refusal.
    type Answers = Arc<std::sync::Mutex<HashMap<(String, String, String), String>>>;

    /// A JSON-RPC endpoint for the gate: chain 137, finalized block 100, and
    /// `calls` answering `eth_call`; "0x" otherwise (no contract there). It
    /// takes batches as `batches` says. `seen` counts the `eth_call`s it
    /// answered.
    async fn fake_rpc(
        calls: Answers,
        batches: Batches,
        seen: Arc<std::sync::atomic::AtomicUsize>,
    ) -> String {
        use axum::http::StatusCode;
        use axum::response::IntoResponse;
        use axum::{Json, extract::State, routing::post};
        fn answer(
            calls: &HashMap<(String, String, String), String>,
            req: &Value,
            seen: &std::sync::atomic::AtomicUsize,
        ) -> Value {
            let id = req["id"].clone();
            let result = match req["method"].as_str().unwrap_or_default() {
                "eth_chainId" => json!("0x89"),
                // `("block", tag, "")` overrides a header: "<number hex> <hash>",
                // or "null" for a block the endpoint does not serve.
                "eth_getBlockByNumber" => {
                    let tag = req["params"][0].as_str().unwrap_or_default().to_string();
                    match calls.get(&("block".to_string(), tag.clone(), String::new())) {
                        Some(v) if v == "null" => Value::Null,
                        Some(v) => {
                            let (n, h) = v.split_once(' ').unwrap();
                            json!({ "number": n, "hash": h, "timestamp": "0x5f5e1000" })
                        }
                        None if tag == "finalized" => json!({
                            "number": "0x64", "hash": format!("0x{:064x}", 100), "timestamp": "0x5f5e1000"
                        }),
                        None => {
                            let n = u64::from_str_radix(tag.trim_start_matches("0x"), 16).unwrap();
                            json!({ "number": tag, "hash": format!("0x{n:064x}"), "timestamp": "0x5f5e1000" })
                        }
                    }
                }
                "eth_call" => {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let p = &req["params"];
                    // A read pinned to the fake chain's own hash of block n
                    // (0x{n:064x}) answers as a read at n; one pinned to any
                    // other hash answers by that hash.
                    let block = match &p[1] {
                        Value::String(tag) => tag.clone(),
                        pinned => {
                            let hash = pinned["blockHash"].as_str().unwrap().to_string();
                            u64::from_str_radix(hash.trim_start_matches("0x"), 16)
                                .ok()
                                .filter(|n| format!("0x{n:064x}") == hash)
                                .map_or(hash, |n| format!("0x{n:x}"))
                        }
                    };
                    let key = (
                        p[0]["to"].as_str().unwrap().to_lowercase(),
                        p[0]["data"].as_str().unwrap().to_string(),
                        block,
                    );
                    let found = calls.get(&key).cloned().unwrap_or_else(|| "0x".into());
                    if let Some(code) = found.strip_prefix("error:") {
                        let code: i64 = code.parse().unwrap();
                        return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": "refused" } });
                    }
                    json!(found)
                }
                _ => {
                    return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "no" } });
                }
            };
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        type Shared = (Answers, Batches, Arc<std::sync::atomic::AtomicUsize>);
        async fn handle(
            State((calls, batches, seen)): State<Shared>,
            Json(body): Json<Value>,
        ) -> axum::response::Response {
            let calls = calls.lock().unwrap().clone();
            match (body, batches) {
                (Value::Array(_), Batches::Refused) => Json(json!({
                    "jsonrpc": "2.0", "id": null, "error": { "code": -32600, "message": "batches are not supported" }
                }))
                .into_response(),
                (Value::Array(_), Batches::BadRequest) => StatusCode::BAD_REQUEST.into_response(),
                (Value::Array(reqs), Batches::Upto(max)) if reqs.len() > max => {
                    StatusCode::PAYLOAD_TOO_LARGE.into_response()
                }
                (Value::Array(reqs), Batches::Geth(max)) if reqs.len() > max => Json(json!([{
                    "jsonrpc": "2.0", "id": reqs[0]["id"], "error": { "code": -32600, "message": "batch too large" }
                }]))
                .into_response(),
                (Value::Array(reqs), _) => {
                    Json(Value::Array(reqs.iter().map(|r| answer(&calls, r, &seen)).collect())).into_response()
                }
                (one, _) => Json(answer(&calls, &one, &seen)).into_response(),
            }
        }
        let app = axum::Router::new()
            .route("/", post(handle))
            .with_state((calls, batches, seen));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    /// The fake chain's header at `number`, as the gate reads the finalized one.
    fn final_at(number: u64) -> BlockHeader {
        BlockHeader {
            number,
            hash: format!("0x{number:064x}"),
            timestamp: 0,
        }
    }

    fn call_key(to: &str, data: Vec<u8>, block: &str) -> (String, String, String) {
        (
            to.to_string(),
            format!("0x{}", hex::encode(data)),
            block.to_string(),
        )
    }

    fn word(v: impl SolValue) -> String {
        format!("0x{}", hex::encode(v.abi_encode()))
    }

    fn nth(i: u64) -> Vec<u8> {
        Factory::collectionsCall {
            index: U256::from(i),
        }
        .abi_encode()
    }

    fn addr(a: &str) -> String {
        word(a.parse::<Address>().unwrap())
    }

    /// The gate reads each list index once at the finalized block and the
    /// newer ones at the latest block until they are final; an index whose
    /// answer is missing fails the attempt and is read again, never skipped.
    /// No creation state is read for a listed collection the walk has not
    /// created, even one the finalized block answers for.
    #[tokio::test]
    async fn the_gate_reads_the_factory_lists() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (v2, v3) = (FACTORIES[0].0, FACTORIES[1].0);
        let a = "0x00000000000000000000000000000000000000a1";
        let b = "0x00000000000000000000000000000000000000b2";
        let c = "0x00000000000000000000000000000000000000c3";
        let p = "0x00000000000000000000000000000000000000e5";
        let size = Factory::collectionsSizeCall {}.abi_encode();
        let mut calls = HashMap::new();
        for block in ["0x64", "latest"] {
            calls.insert(call_key(v2, size.clone(), block), word(U256::from(2)));
        }
        calls.insert(call_key(v3, size.clone(), "0x64"), word(U256::from(1)));
        calls.insert(call_key(v3, size.clone(), "latest"), word(U256::from(2)));
        calls.insert(call_key(v2, nth(0), "0x64"), addr(a));
        calls.insert(call_key(v3, nth(0), "0x64"), addr(b));
        calls.insert(call_key(v3, nth(1), "latest"), addr(p));
        for (call, answer) in [
            (
                Collection::nameCall {}.abi_encode(),
                word("Alpha".to_string()),
            ),
            (
                Collection::symbolCall {}.abi_encode(),
                word("ALP".to_string()),
            ),
            (Collection::creatorCall {}.abi_encode(), addr(CREATOR)),
            (Collection::isApprovedCall {}.abi_encode(), word(false)),
            (Collection::isEditableCall {}.abi_encode(), word(true)),
        ] {
            calls.insert(call_key(a, call, "0x64"), answer);
        }
        let calls = Arc::new(std::sync::Mutex::new(calls));
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let url = fake_rpc(calls.clone(), Batches::Upto(100), seen.clone()).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let hints = || async {
            sqlx::query_as::<_, (String, i32, String, bool)>(
                "SELECT factory, idx, address, finalized FROM shop.collection_hint ORDER BY address",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        // v2's index 1 does not answer: the attempt fails, the read hints stay.
        let err = gate(POLYGON, &pool, &rpc, None).await.unwrap_err();
        assert!(format!("{err:#}").contains(&format!("{v2}[1]")), "{err:#}");
        let seeded: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_seed")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(seeded, 0, "nothing past a list it could not read whole");
        calls
            .lock()
            .unwrap()
            .insert(call_key(v2, nth(1), "0x64"), addr(c));
        assert_eq!(gate(POLYGON, &pool, &rpc, None).await.unwrap(), None);
        assert_eq!(
            hints().await,
            vec![
                (v2.into(), 0, a.into(), true),
                (v3.into(), 0, b.into(), true),
                (v2.into(), 1, c.into(), true),
                (v3.into(), 1, p.into(), false),
            ]
        );
        let seeds: Vec<(String, String, String, String, bool, bool, i64)> = sqlx::query_as(
            "SELECT contract_address, name, symbol, creator, is_approved, is_editable, read_block FROM shop.collection_seed",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            seeds,
            vec![],
            "creation reads wait for the walk to create each collection"
        );

        // The provisional index is read again at every refresh; a reorg put
        // another collection there, and the finalized block reaches it.
        let d = "0x00000000000000000000000000000000000000d4";
        calls
            .lock()
            .unwrap()
            .insert(call_key(v3, nth(1), "latest"), addr(d));
        assert_eq!(
            refresh_hints(POLYGON, &pool, &rpc, &final_at(100))
                .await
                .unwrap()
                .added,
            1,
            "d, provisional"
        );
        calls
            .lock()
            .unwrap()
            .insert(call_key(v3, size.clone(), "0x64"), word(U256::from(2)));
        calls
            .lock()
            .unwrap()
            .insert(call_key(v3, nth(1), "0x64"), addr(d));
        assert_eq!(
            refresh_hints(POLYGON, &pool, &rpc, &final_at(100))
                .await
                .unwrap()
                .added,
            1,
            "d made final"
        );
        assert_eq!(
            hints()
                .await
                .into_iter()
                .filter(|h| h.0 == v3)
                .collect::<Vec<_>>(),
            vec![
                (v3.into(), 0, b.into(), true),
                (v3.into(), 1, d.into(), true),
                (v3.into(), 1, p.into(), false)
            ],
            "the address the reorg replaced stays a provisional hint"
        );
        // Every list final up to the finalized block: only the four sizes.
        let before = seen.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(
            refresh_hints(POLYGON, &pool, &rpc, &final_at(100))
                .await
                .unwrap()
                .added,
            0
        );
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst) - before, 4);
    }

    /// A fresh node's lists are read over several attempts, at most
    /// [`HINT_READS_PER_REFRESH`] indexes each, the attempt waiting until
    /// they are whole; what a refresh read is kept even when an index in it
    /// is refused.
    #[tokio::test]
    async fn long_lists_are_read_over_several_attempts() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (v2, v3) = (FACTORIES[0].0, FACTORIES[1].0);
        let total = HINT_READS_PER_REFRESH as u64 + 200;
        let size = Factory::collectionsSizeCall {}.abi_encode();
        let mut calls = HashMap::new();
        for block in ["0x64", "latest"] {
            calls.insert(call_key(v2, size.clone(), block), word(U256::from(total)));
            calls.insert(call_key(v3, size.clone(), block), word(U256::ZERO));
        }
        for i in 0..total {
            let a = format!("0x{:040x}", 0x1000 + i);
            calls.insert(call_key(v2, nth(i), "0x64"), addr(&a));
        }
        calls.insert(call_key(v2, nth(450), "0x64"), "error:-32005".into());
        let calls = Arc::new(std::sync::Mutex::new(calls));
        let url = fake_rpc(calls.clone(), Batches::Upto(100), Arc::default()).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let count = || async {
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM shop.collection_hint")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let err = gate(POLYGON, &pool, &rpc, None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains(&format!("{v2}[450]")),
            "{err:#}"
        );
        assert_eq!(
            count().await,
            HINT_READS_PER_REFRESH as i64 - 1,
            "the chunks around it kept"
        );
        calls.lock().unwrap().insert(
            call_key(v2, nth(450), "0x64"),
            addr(&format!("0x{:040x}", 0x1000 + 450)),
        );
        assert_eq!(
            gate(POLYGON, &pool, &rpc, None).await.unwrap(),
            None,
            "201 left: one attempt"
        );
        assert_eq!(count().await, total as i64);

        let fresh = crate::db::scratch::isolated_pool(2).await.unwrap();
        let waiting = gate(POLYGON, &fresh, &rpc, None).await.unwrap();
        assert_eq!(
            waiting.as_deref(),
            Some("collections matic: 200 factory list indexes still to read")
        );
        assert_eq!(gate(POLYGON, &fresh, &rpc, None).await.unwrap(), None);
    }

    /// A size no list reaches fails the refresh at once, before any index
    /// is enumerated or read.
    #[tokio::test]
    async fn an_implausible_list_size_fails_without_reading() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let size = Factory::collectionsSizeCall {}.abi_encode();
        for huge in [
            U256::from(u64::MAX),
            U256::from(MAX_LIST_SIZE) + U256::from(1),
        ] {
            let mut calls = HashMap::new();
            for (f, _) in FACTORIES {
                for block in ["0x64", "latest"] {
                    calls.insert(call_key(f, size.clone(), block), word(huge));
                }
            }
            let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let url = fake_rpc(
                Arc::new(std::sync::Mutex::new(calls)),
                Batches::Upto(100),
                seen.clone(),
            )
            .await;
            let http = crate::http::Outbound::for_tests();
            let started = std::time::Instant::now();
            let err = refresh_hints(POLYGON, &pool, &Rpc::at(&http, &url), &final_at(100))
                .await
                .unwrap_err();
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            assert!(format!("{err:#}").contains("past 1000000"), "{err:#}");
            assert_eq!(
                seen.load(std::sync::atomic::Ordering::SeqCst),
                4,
                "the sizes alone"
            );
        }
    }

    /// The final indexes of both lists come before any provisional one, and
    /// a provisional tail longer than one refresh never holds the attempt
    /// back once the lists are final: consecutive gates walk.
    #[tokio::test]
    async fn a_long_provisional_tail_never_holds_the_walk() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let (v2, v3) = (FACTORIES[0].0, FACTORIES[1].0);
        let size = Factory::collectionsSizeCall {}.abi_encode();
        let tail = HINT_READS_PER_REFRESH as u64 + 1;
        let mut calls = HashMap::new();
        calls.insert(call_key(v2, size.clone(), "0x64"), word(U256::from(600)));
        calls.insert(
            call_key(v2, size.clone(), "latest"),
            word(U256::from(600 + tail)),
        );
        calls.insert(call_key(v3, size.clone(), "0x64"), word(U256::from(600)));
        calls.insert(call_key(v3, size.clone(), "latest"), word(U256::from(600)));
        for i in 0..600 {
            calls.insert(
                call_key(v2, nth(i), "0x64"),
                addr(&format!("0x{:040x}", 0x1000 + i)),
            );
            calls.insert(
                call_key(v3, nth(i), "0x64"),
                addr(&format!("0x{:040x}", 0x9000 + i)),
            );
        }
        for i in 600..600 + tail {
            calls.insert(
                call_key(v2, nth(i), "latest"),
                addr(&format!("0x{:040x}", 0x1000 + i)),
            );
        }
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let first = refresh_hints(POLYGON, &pool, &rpc, &final_at(100))
            .await
            .unwrap();
        assert_eq!(
            (first.remaining, first.provisional_unread),
            (200, tail as usize),
            "v2's 600 and 400 of v3's: every final read before a provisional one"
        );
        let second = refresh_hints(POLYGON, &pool, &rpc, &final_at(100))
            .await
            .unwrap();
        assert_eq!(
            (second.remaining, second.provisional_unread),
            (0, tail as usize - 800)
        );
        for _ in 0..2 {
            assert_eq!(
                gate(POLYGON, &pool, &rpc, None).await.unwrap(),
                None,
                "the final lists are whole"
            );
        }
        let provisional: i64 =
            sqlx::query_scalar("SELECT count(*) FROM shop.collection_hint WHERE NOT finalized")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(provisional, HINT_READS_PER_REFRESH as i64);
        let seeded: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_seed")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(seeded, 0, "no code anywhere: nothing seeded");
    }

    /// Holes are counted below the finalized size the endpoint answers now:
    /// a final row stored past it (read through an endpoint that was ahead)
    /// does not hide a hole below it.
    #[tokio::test]
    async fn a_lagging_endpoint_still_reads_the_holes_below_its_size() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let (v2, v3) = (FACTORIES[0].0, FACTORIES[1].0);
        sqlx::query(
            "INSERT INTO shop.collection_hint (network, factory, idx, address, finalized) \
             VALUES ('matic', $1, 1, '0x00000000000000000000000000000000000000b1', true)",
        )
        .bind(v2)
        .execute(&pool)
        .await
        .unwrap();
        let size = Factory::collectionsSizeCall {}.abi_encode();
        let a = "0x00000000000000000000000000000000000000a0";
        let mut calls = HashMap::new();
        for block in ["0x64", "latest"] {
            calls.insert(call_key(v2, size.clone(), block), word(U256::from(1)));
            calls.insert(call_key(v3, size.clone(), block), word(U256::ZERO));
        }
        calls.insert(call_key(v2, nth(0), "0x64"), addr(a));
        let url = fake_rpc(
            Arc::new(std::sync::Mutex::new(calls)),
            Batches::Upto(100),
            Arc::default(),
        )
        .await;
        let http = crate::http::Outbound::for_tests();
        let refreshed = refresh_hints(POLYGON, &pool, &Rpc::at(&http, &url), &final_at(100))
            .await
            .unwrap();
        assert_eq!((refreshed.added, refreshed.remaining), (1, 0));
        let read: bool = sqlx::query_scalar(
            "SELECT finalized FROM shop.collection_hint WHERE factory = $1 AND idx = 0 AND address = $2",
        )
        .bind(v2)
        .bind(a)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(read);
    }

    /// An endpoint that does not take batches is asked each call alone; one
    /// that refuses a large batch is sent halves; a call refused with an
    /// error keeps its code, a call that returned nothing is no answer.
    #[tokio::test]
    async fn calls_adapt_to_the_endpoints_batches() {
        let to = "0x00000000000000000000000000000000000000a1";
        let name = Collection::nameCall {}.abi_encode();
        let symbol = Collection::symbolCall {}.abi_encode();
        let mut answers = HashMap::new();
        answers.insert(
            call_key(to, name.clone(), "latest"),
            word("Alpha".to_string()),
        );
        answers.insert(
            call_key(to, symbol.clone(), "latest"),
            "error:-32005".to_string(),
        );
        let answers = Arc::new(std::sync::Mutex::new(answers));
        let http = crate::http::Outbound::for_tests();
        let calls: Vec<(String, Vec<u8>)> = [
            &name,
            &symbol,
            &name,
            &name,
            &Collection::creatorCall {}.abi_encode(),
        ]
        .into_iter()
        .map(|d| (to.to_string(), d.clone()))
        .collect();
        for batches in [
            Batches::Refused,
            Batches::Upto(2),
            Batches::Upto(100),
            Batches::BadRequest,
            Batches::Geth(2),
        ] {
            let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let url = fake_rpc(answers.clone(), batches, seen.clone()).await;
            let got = eth_calls(&Rpc::at(&http, &url), &calls, &json!("latest"))
                .await
                .unwrap();
            let alpha = Ok(Some("Alpha".to_string().abi_encode()));
            assert_eq!(
                got,
                vec![alpha.clone(), Err(-32005), alpha.clone(), alpha, Ok(None)],
                "{batches:?}"
            );
            assert_eq!(
                seen.load(std::sync::atomic::Ordering::SeqCst),
                calls.len(),
                "each call answered once"
            );
            assert_eq!(refusals(&got), Some((1, -32005)));
        }
    }

    /// An endpoint of another chain is refused before anything is read.
    #[tokio::test]
    async fn the_gate_refuses_another_chain() {
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        use axum::{Json, routing::post};
        let app = axum::Router::new().route(
            "/",
            post(|Json(req): Json<Value>| async move {
                Json(json!({ "jsonrpc": "2.0", "id": req["id"], "result": "0x13882" }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let http = crate::http::Outbound::for_tests();
        let url = format!("http://{addr}");
        let err = gate(POLYGON, &pool, &Rpc::at(&http, &url), None)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("chain"), "{err:#}");
        let hints: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_hint")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hints, 0);
    }

    /// The curation fixture: the transactions behind the real logs' curation
    /// kinds, the times of the blocks the subgraph curated in, and the
    /// subgraph's curations of `CREATED` and `OLDER`.
    fn curation_fixture() -> Value {
        serde_json::from_str(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/services/catalyst/tests/fixtures/shop/collections-polygon-curations.json"
        )))
        .unwrap()
    }

    /// The real logs' rows, with the fixture's block times (a block the
    /// subgraph curated in) or the block number.
    fn curation_rows(fixture: &Value) -> Vec<CollectionEvent> {
        fixture_logs_rows(&fixture["block_times"])
    }

    fn fixture_logs_rows(times: &Value) -> Vec<CollectionEvent> {
        fixture()
            .iter()
            .filter_map(|log| {
                let block = chain_walk::log_position(log).0;
                let time = times[block.to_string()].as_i64().unwrap_or(block);
                decode_log(POLYGON, log, time).unwrap()
            })
            .collect()
    }

    /// The real logs, each with its transaction's index in the block from
    /// the curation fixture, where it holds the transaction.
    fn curation_logs_of(fixture: &Value) -> Vec<Value> {
        let logs: Vec<Value> = serde_json::from_str(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/services/catalyst/tests/fixtures/shop/collections-polygon-logs.json"
        )))
        .unwrap();
        logs.into_iter()
            .map(|mut log| {
                let hash = log["transactionHash"]
                    .as_str()
                    .unwrap()
                    .to_ascii_lowercase();
                if let Some(index) = fixture["transactions"][&hash]["transactionIndex"].as_u64() {
                    log["transactionIndex"] = json!(format!("0x{index:x}"));
                }
                log
            })
            .collect()
    }

    /// When a fake endpoint's delayed replies are due, told to a test that
    /// moves a paused clock to each ([`on_replies`]).
    #[derive(Default)]
    struct Due(std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<tokio::time::Instant>>>);

    impl Due {
        /// Waits `ms` on Tokio's clock, having told the test listening, if
        /// any, when the wait ends.
        async fn wait(&self, ms: u64) {
            if ms == 0 {
                return;
            }
            let due = tokio::time::Instant::now() + std::time::Duration::from_millis(ms);
            let listening = self.0.lock().unwrap().clone();
            if let Some(listening) = listening {
                let _ = listening.send(due);
            }
            tokio::time::sleep_until(due).await;
        }
    }

    /// The chain behind [`curation_rpc`].
    #[derive(Default)]
    struct CurationChain {
        /// When its delayed replies are due.
        due: Due,
        /// A barrier every request naming block 97,780,435 waits at: the
        /// reads of two attempts made at once.
        empty_meet: std::sync::Mutex<Option<Arc<tokio::sync::Barrier>>>,
        /// Event 97,780,435/8's metadata set to `'unattested'`, once, as
        /// the next transaction read arrives: a change in the middle of the
        /// attempt's confirmation.
        before_tx: std::sync::Mutex<Option<PgPool>>,
        /// The transactions by hash (`from`, `input`).
        txs: Value,
        logs: Vec<Value>,
        /// Blocks whose `eth_getLogs` fails.
        failing: std::sync::Mutex<BTreeSet<u64>>,
        /// Blocks asked for.
        asked: std::sync::Mutex<Vec<u64>>,
        /// Transactions answered under another hash, as a reorganised or
        /// misplaced position would be.
        impostors: std::sync::Mutex<HashMap<String, String>>,
        /// An endpoint without batches: a batch is answered with none.
        batchless: std::sync::atomic::AtomicBool,
        /// Milliseconds each answer takes.
        delay_ms: std::sync::atomic::AtomicU64,
        /// Statements run while the first `eth_getLogs` is answered: writes
        /// that land between the gate's read and its save.
        meanwhile: std::sync::Mutex<Option<(PgPool, Vec<String>)>>,
        /// Blocks whose `eth_getLogs` fails the whole HTTP request, as a
        /// transport error does.
        poison: std::sync::Mutex<BTreeSet<u64>>,
        /// Blocks whose `eth_getLogs` stalls 5 s, then fails the request.
        stalled: std::sync::Mutex<BTreeSet<u64>>,
        /// With a paused test clock, announce each held request and leave its reply pending.
        held_stall: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
        /// Blocks whose transaction reads stall 5 s, then fail the request.
        tx_stalled: std::sync::Mutex<BTreeSet<u64>>,
        /// Blocks whose transaction reads answer a JSON-RPC error.
        tx_errors: std::sync::Mutex<BTreeSet<u64>>,
        /// Transaction reads asked for, by block and index.
        tx_asked: std::sync::Mutex<Vec<(u64, u64)>>,
        /// Blocks whose `eth_getLogs` answers no log at all, as a backend
        /// that lags or has pruned the block does.
        empty_logs: std::sync::Mutex<BTreeSet<u64>>,
        /// Every request answered 502, as an endpoint that is down.
        down: std::sync::atomic::AtomicBool,
        /// Every array answered 502 (plain requests answered), as an
        /// endpoint briefly overloaded.
        arrays_fail: std::sync::atomic::AtomicBool,
        /// Every answer also carries `"error": null`, as some endpoints do.
        null_error: std::sync::atomic::AtomicBool,
        /// Milliseconds a refused batch takes, as a plain request does.
        refusal_delay: std::sync::atomic::AtomicU64,
        /// Arrival of the first RPC, before any simulated delay.
        first_request: std::sync::OnceLock<std::time::Instant>,
        /// HTTP requests received, batches and plain alike.
        sends: std::sync::atomic::AtomicUsize,
        /// Requests of a batch answered, the first ones (0: all).
        batch_answers: std::sync::atomic::AtomicUsize,
        /// The most blocks one HTTP request named.
        widest: std::sync::atomic::AtomicUsize,
        /// HTTP requests whose body was an array.
        arrays: std::sync::atomic::AtomicUsize,
        /// Arrays answered with one JSON-RPC error, as an endpoint without
        /// batches may answer them.
        batch_error: std::sync::atomic::AtomicBool,
    }

    /// A Polygon endpoint for the curation steps: `eth_getLogs` of one block,
    /// by emitter and first topic, and `eth_getTransactionByBlockNumberAndIndex`
    /// through the logs' hashes. `eth_getTransactionByHash` answers `null`, as
    /// a pruned node does for an old transaction; so does a position whose
    /// hash `txs` lacks.
    async fn curation_rpc(txs: Value, logs: Vec<Value>) -> (String, Arc<CurationChain>) {
        use axum::{Json, extract::State, routing::post};
        use std::sync::atomic::Ordering;
        fn number(v: &Value) -> u64 {
            u64::from_str_radix(v.as_str().unwrap().trim_start_matches("0x"), 16).unwrap()
        }
        fn answer(chain: &CurationChain, req: &Value) -> Value {
            let id = req["id"].clone();
            let p = &req["params"];
            let result = match req["method"].as_str().unwrap_or_default() {
                "eth_getTransactionByHash" => Value::Null,
                "eth_getTransactionByBlockNumberAndIndex" => {
                    let (block, index) = (number(&p[0]), number(&p[1]));
                    chain.tx_asked.lock().unwrap().push((block, index));
                    if chain.tx_errors.lock().unwrap().contains(&block) {
                        return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "unavailable" } });
                    }
                    chain
                        .logs
                        .iter()
                        .find(|l| {
                            number(&l["blockNumber"]) == block
                                && l.get("transactionIndex")
                                    .is_some_and(|i| number(i) == index)
                        })
                        .and_then(|l| {
                            let hash = l["transactionHash"].as_str()?.to_ascii_lowercase();
                            let tx = chain.txs.get(&hash)?;
                            let shown = chain
                                .impostors
                                .lock()
                                .unwrap()
                                .get(&hash)
                                .cloned()
                                .unwrap_or(hash);
                            Some(json!({ "hash": shown, "from": tx["from"], "input": tx["input"] }))
                        })
                        .unwrap_or(Value::Null)
                }
                "eth_getLogs" => {
                    let block = number(&p[0]["fromBlock"]);
                    chain.asked.lock().unwrap().push(block);
                    if chain.failing.lock().unwrap().contains(&block) {
                        return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "unavailable" } });
                    }
                    if chain.empty_logs.lock().unwrap().contains(&block) {
                        return json!({ "jsonrpc": "2.0", "id": id, "result": [] });
                    }
                    let emitters: Vec<String> = p[0]["address"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|a| a.as_str().unwrap().to_ascii_lowercase())
                        .collect();
                    let topics = p[0]["topics"][0].as_array().unwrap();
                    Value::Array(
                        chain
                            .logs
                            .iter()
                            .filter(|l| {
                                number(&l["blockNumber"]) == block
                                    && emitters.contains(
                                        &l["address"].as_str().unwrap().to_ascii_lowercase(),
                                    )
                                    && topics.contains(&l["topics"][0])
                            })
                            .cloned()
                            .collect(),
                    )
                }
                _ => {
                    return json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "no" } });
                }
            };
            if chain.null_error.load(std::sync::atomic::Ordering::SeqCst) {
                return json!({ "jsonrpc": "2.0", "id": id, "result": result, "error": null });
            }
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        }
        async fn handle(
            State(chain): State<Arc<CurationChain>>,
            Json(body): Json<Value>,
        ) -> axum::response::Response {
            use axum::response::IntoResponse;
            chain.first_request.get_or_init(std::time::Instant::now);
            if body
                .to_string()
                .contains("eth_getTransactionByBlockNumberAndIndex")
            {
                let pool = chain.before_tx.lock().unwrap().take();
                if let Some(pool) = pool {
                    sqlx::query(
                        "UPDATE shop.collection_event SET metadata = 'unattested' \
                         WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
            }
            chain.sends.fetch_add(1, Ordering::SeqCst);
            if body.is_array() {
                chain.arrays.fetch_add(1, Ordering::SeqCst);
            }
            if chain.down.load(Ordering::SeqCst)
                || (body.is_array() && chain.arrays_fail.load(Ordering::SeqCst))
            {
                return axum::http::StatusCode::BAD_GATEWAY.into_response();
            }
            let requests: Vec<Value> = match &body {
                Value::Array(requests) => requests.clone(),
                request => vec![request.clone()],
            };
            let blocks: BTreeSet<u64> = requests
                .iter()
                .filter_map(|r| match r["method"].as_str() {
                    Some("eth_getLogs") => Some(number(&r["params"][0]["fromBlock"])),
                    Some("eth_getTransactionByBlockNumberAndIndex") => {
                        Some(number(&r["params"][0]))
                    }
                    _ => None,
                })
                .collect();
            if blocks.contains(&97_780_435) {
                let meet = chain.empty_meet.lock().unwrap().clone();
                if let Some(meet) = meet {
                    meet.wait().await;
                }
            }
            chain.widest.fetch_max(blocks.len(), Ordering::SeqCst);
            if body.is_array() && chain.batch_error.load(Ordering::SeqCst) {
                return Json(json!({ "jsonrpc": "2.0", "id": null,
                                    "error": { "code": -32600, "message": "batch requests are not supported" } }))
                    .into_response();
            }
            if body.is_array() && chain.batchless.load(Ordering::SeqCst) {
                chain
                    .due
                    .wait(chain.refusal_delay.load(Ordering::SeqCst))
                    .await;
                return Json(json!([])).into_response();
            }
            let poisoned = requests.iter().any(|r| {
                r["method"] == "eth_getLogs"
                    && chain
                        .poison
                        .lock()
                        .unwrap()
                        .contains(&number(&r["params"][0]["fromBlock"]))
            });
            let stalled = requests.iter().any(|r| {
                (r["method"] == "eth_getLogs"
                    && chain
                        .stalled
                        .lock()
                        .unwrap()
                        .contains(&number(&r["params"][0]["fromBlock"])))
                    || (r["method"] == "eth_getTransactionByBlockNumberAndIndex"
                        && chain
                            .tx_stalled
                            .lock()
                            .unwrap()
                            .contains(&number(&r["params"][0])))
            });
            if stalled {
                let held = chain.held_stall.lock().unwrap().clone();
                if let Some(held) = held {
                    held.send(()).unwrap();
                    return std::future::pending().await;
                }
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            if poisoned || stalled {
                return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            chain.due.wait(chain.delay_ms.load(Ordering::SeqCst)).await;
            if requests.iter().any(|r| r["method"] == "eth_getLogs") {
                let meanwhile = chain.meanwhile.lock().unwrap().take();
                if let Some((pool, statements)) = meanwhile {
                    for statement in statements {
                        sqlx::query(sqlx::AssertSqlSafe(statement))
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                }
            }
            let mut answers: Vec<Value> = requests.iter().map(|r| answer(&chain, r)).collect();
            let answered = chain.batch_answers.load(Ordering::SeqCst);
            if body.is_array() && answered > 0 {
                answers.truncate(answered);
            }
            Json(if body.is_array() {
                Value::Array(answers)
            } else {
                answers.into_iter().next().unwrap()
            })
            .into_response()
        }
        let chain = Arc::new(CurationChain {
            txs,
            logs,
            ..Default::default()
        });
        let app = axum::Router::new()
            .route("/{*endpoint}", post(handle))
            .with_state(chain.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        // A path of its own: what this process learns about an endpoint
        // (it refuses arrays) never reaches another test's on a reused port.
        static ENDPOINTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let url = format!(
            "http://{}/endpoint-{}",
            listener.local_addr().unwrap(),
            ENDPOINTS.fetch_add(1, Ordering::SeqCst)
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, chain)
    }

    /// The logs a chain holds for curation `rows`: one per `SetApproved` or
    /// `RescueItem`, each transaction first in its block.
    fn logs_of(rows: &[CollectionEvent]) -> Vec<Value> {
        rows.iter()
            .filter_map(|r| {
                Some(json!({
                    "blockNumber": format!("0x{:x}", r.block_number),
                    "logIndex": format!("0x{:x}", r.log_index),
                    "address": r.contract_address,
                    "topics": [tx_kind_topic(r.kind)?],
                    "data": "0x",
                    "transactionHash": r.tx_hash.clone()?,
                    "transactionIndex": "0x0",
                }))
            })
            .collect()
    }

    async fn latest_at(
        pool: &PgPool,
        collection: &str,
        through: i64,
    ) -> Option<Option<curations::Curation>> {
        bind_collections_cursor(pool, 137).await;
        let mut conn = pool.acquire().await.unwrap();
        let mut by =
            curations::latest_curations(&mut conn, 137, &[collection.to_string()], through)
                .await
                .unwrap();
        match by.remove(collection).unwrap() {
            curations::Newest::Unknown => None,
            curations::Newest::Uncurated => Some(None),
            curations::Newest::Curated(c) => Some(Some(c)),
        }
    }

    /// The collections index's cursor on `matic`, bound to `chain`: the
    /// chain a curations read names.
    async fn bind_collections_cursor(pool: &PgPool, chain: i64) {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, full_history, chain_id) \
             VALUES ('collections', 'matic', 0, 0, true, $1) \
             ON CONFLICT (indexer, network) DO UPDATE SET chain_id = EXCLUDED.chain_id",
        )
        .bind(chain)
        .execute(pool)
        .await
        .unwrap();
    }

    /// Time passes: every deferred read is due.
    async fn retry_now(pool: &PgPool) {
        sqlx::query("UPDATE shop.collection_event_tx SET retry_after = NULL")
            .execute(pool)
            .await
            .unwrap();
    }

    /// The subgraph's curation `id` as the read answers it.
    fn subgraph_curation(fixture: &Value, id_suffix: &str) -> curations::Curation {
        let c = fixture["curations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"].as_str().unwrap().ends_with(id_suffix))
            .unwrap_or_else(|| panic!("no subgraph curation {id_suffix}"));
        curations::Curation {
            id: c["id"].as_str().unwrap().to_string(),
            collection: c["collection"].as_str().unwrap().to_string(),
            curator: c["curator"].as_str().unwrap().to_string(),
            is_approved: c["isApproved"].as_bool().unwrap(),
            timestamp: c["timestamp"].as_str().unwrap().parse().unwrap(),
        }
    }

    fn fixture_hash(fixture: &Value, prefix: &str) -> String {
        fixture["transactions"]
            .as_object()
            .unwrap()
            .keys()
            .find(|h| h.starts_with(prefix))
            .unwrap()
            .clone()
    }

    /// The fixture's rows of `collection_event_tx`: block, log index, hash,
    /// resolved, attempts.
    async fn tx_rows(pool: &PgPool) -> Vec<(i64, i32, Option<String>, bool, i32)> {
        sqlx::query_as(
            "SELECT block_number, log_index, tx_hash, resolved, attempts \
             FROM shop.collection_event_tx ORDER BY 1, 2",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// On the real logs and transactions, the newest curation of `CREATED`
    /// is the subgraph's at every height: two rescues of new content in one
    /// transaction (the subgraph's id order picks log 9 over log 10), a
    /// `SetApproved` past the rescue start that is no curation, then a later
    /// rescue. Until the gate reads the transactions, nothing is answered.
    /// `OLDER`'s rescue needs its `AddItem`, which these logs do not hold, so
    /// it is no curation here. Every transaction is read by its position:
    /// the endpoint answers no hash lookup.
    #[tokio::test]
    async fn the_newest_curation_is_the_subgraphs_on_real_polygon_logs() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            None,
            "unresolved"
        );

        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let resolved = resolve_curators(&pool, &Rpc::at(&http, &url))
            .await
            .unwrap();
        assert_eq!(resolved, 5, "every curation kind's transaction");
        let placed: Vec<(String, i32)> = sqlx::query_as(
            "SELECT DISTINCT tx_hash, tx_index FROM shop.collection_event_tx ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let mut expected: Vec<(String, i32)> = fixture["transactions"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(hash, tx)| {
                (
                    hash.clone(),
                    i32::try_from(tx["transactionIndex"].as_i64().unwrap()).unwrap(),
                )
            })
            .collect();
        expected.sort();
        assert_eq!(placed, expected, "each read by its position in the block");

        for (through, newest) in [
            (97_732_791, None),
            (97_732_792, Some("-9")),
            (97_732_808, Some("-9")),
            (97_895_000, Some("-8")),
        ] {
            assert_eq!(
                latest_at(&pool, CREATED, through).await,
                Some(newest.map(|suffix| subgraph_curation(&fixture, suffix))),
                "through {through}"
            );
        }
        assert_eq!(latest_at(&pool, OLDER, 97_895_000).await, Some(None));
    }

    /// An event stored before the table, or kept when a walk met it again,
    /// has no row: nothing reads the chain for it, and its collection's
    /// curations stay unknown. A rebuild walks it again, with its own log's
    /// hash, and the gate then resolves it.
    #[tokio::test]
    async fn an_event_stored_before_the_table_waits_for_a_rebuild() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let rows = curation_rows(&fixture);
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &rows)
            .await
            .unwrap();
        sqlx::query("DELETE FROM shop.collection_event_tx")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            None,
            "an event without a row holds the read"
        );
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        assert!(chain.asked.lock().unwrap().is_empty(), "nothing read");

        // A walk that meets the stored events again keeps them, and its
        // logs give them no row: they are another write's.
        assert_eq!(
            insert_events(&mut conn, ChainNet::Matic, &rows)
                .await
                .unwrap(),
            0
        );
        assert!(tx_rows(&pool).await.is_empty());

        // A rebuild: the walk rewinds past them and walks them again.
        CollectionsIndex::default()
            .rewind(&mut conn, 97_000_000)
            .await
            .unwrap();
        insert_events(&mut conn, ChainNet::Matic, &rows)
            .await
            .unwrap();
        drop(conn);
        assert_eq!(tx_rows(&pool).await.len(), 5);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 5);
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
    }

    /// Another branch's log at an event's position, with the same payload
    /// but another block, transaction and committee sender, is not the
    /// event's: a hashless event takes no transaction from it (it has no
    /// row), and an event walked with its hash keeps waiting for its own.
    /// Either way only that collection's read waits.
    #[tokio::test]
    async fn another_branchs_log_at_the_position_is_not_taken() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut logs = curation_logs_of(&fixture);
        let mut txs = fixture["transactions"].clone();
        let foreign = format!("0x{:064x}", 12_345);
        for l in &mut logs {
            if hex_field(l, "blockNumber") == Some(97_780_435)
                && hex_field(l, "logIndex") == Some(8)
            {
                l["blockHash"] = json!(format!("0x{:064x}", 88_888));
                l["transactionHash"] = json!(foreign);
            }
        }
        txs[&foreign] = json!({
            "from": format!("0x{:040x}", 67_890),
            "input": format!("0x81c9308e{}", "00".repeat(32)),
        });
        let (url, _) = curation_rpc(txs, logs).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);

        let hashless: Vec<CollectionEvent> = curation_rows(&fixture)
            .into_iter()
            .map(|r| CollectionEvent { tx_hash: None, ..r })
            .collect();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &hashless)
            .await
            .unwrap();
        assert!(tx_rows(&pool).await.is_empty(), "no hash, no row");
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);

        CollectionsIndex::default()
            .rewind(&mut conn, 97_000_000)
            .await
            .unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 4);
        let left: Vec<(i64, bool, i32)> = tx_rows(&pool)
            .await
            .into_iter()
            .filter(|r| !r.3)
            .map(|(b, _, _, r, a)| (b, r, a))
            .collect();
        assert_eq!(left, [(97_780_435, false, 1)]);
        assert_eq!(
            latest_at(&pool, CREATED, 97_780_000).await,
            Some(Some(subgraph_curation(&fixture, "-9")))
        );
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        assert_eq!(latest_at(&pool, OLDER, 97_895_000).await, Some(None));
    }

    /// A row written again between the gate's read and its save (its event
    /// removed and walked anew, with the same fields and hash) is another
    /// row: that save leaves it as it was, undeferred, and the next attempt
    /// reads it.
    #[tokio::test]
    async fn a_row_written_again_during_the_read_is_read_again() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "CREATE TABLE replaced AS SELECT * FROM shop.collection_event WHERE block_number = 97163148".into(),
                "CREATE TABLE replaced_tx AS SELECT * FROM shop.collection_event_tx WHERE block_number = 97163148".into(),
                "DELETE FROM shop.collection_event WHERE block_number = 97163148".into(),
                "INSERT INTO shop.collection_event SELECT * FROM replaced".into(),
                "INSERT INTO shop.collection_event_tx SELECT * FROM replaced_tx".into(),
            ],
        ));
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 4);
        let left: Vec<(i64, i32)> = tx_rows(&pool)
            .await
            .into_iter()
            .filter(|r| !r.3)
            .map(|(b, _, _, _, a)| (b, a))
            .collect();
        assert_eq!(
            left,
            [(97_163_148, 0)],
            "the row read is gone; the new one is left as it was"
        );
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 1);
    }

    /// At the gate's own page and chunk sizes, a block whose `eth_getLogs`
    /// keeps failing the whole HTTP request leaves only its own event
    /// unread: the events read with it in the same chunk resolve, and the
    /// other collection's read is answered.
    #[tokio::test]
    async fn a_failing_block_leaves_its_chunk_mates_readable() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.poison.lock().unwrap().insert(97_163_148);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let mut passes = Vec::new();
        for _ in 0..3 {
            passes.push(resolve_curators(&pool, &rpc).await.unwrap());
        }
        assert_eq!(passes, [4, 0, 0], "the failed one waits for its retry");
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
        let left: Vec<(i64, i32)> = tx_rows(&pool)
            .await
            .into_iter()
            .filter(|r| !r.3)
            .map(|(b, _, _, _, a)| (b, a))
            .collect();
        assert_eq!(left, [(97_163_148, 1)]);
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        chain.poison.lock().unwrap().clear();
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 1);
    }

    /// A hex quantity is `0x` and hex digits: no sign, no empty digits.
    #[test]
    fn a_hex_field_takes_digits_only() {
        let v = json!({ "a": "0x1f", "b": "0x-1", "c": "0x", "d": "1f", "e": "0x+1" });
        assert_eq!(hex_field(&v, "a"), Some(31));
        for key in ["b", "c", "d", "e", "f"] {
            assert_eq!(hex_field(&v, key), None, "{key}");
        }
    }

    #[tokio::test]
    async fn a_failed_save_releases_its_locks_before_deferral() {
        use sqlx::Connection;

        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let mut writer = pool.acquire().await.unwrap();
        insert_events(
            &mut writer,
            ChainNet::Matic,
            &curation_rows(&curation_fixture()),
        )
        .await
        .unwrap();
        let positions: Vec<_> = tx_rows(&pool)
            .await
            .into_iter()
            .map(|r| (r.0, r.1))
            .collect();
        let mut retry = pool.acquire().await.unwrap();
        let mut tx = writer.begin().await.unwrap();
        let held = lock_free(&mut tx, &positions).await.unwrap();
        assert_eq!(held.len(), 5);
        assert!(lock_free(&mut retry, &positions).await.unwrap().is_empty());

        // Simulate a client-side error with the transaction still open.
        // Keep the writer checked out so no pool ping can flush a queued rollback.
        let failure = anyhow::anyhow!("failed to save");
        assert!(finish_save::<()>(tx, Err(failure)).await.is_err());
        assert_eq!(lock_free(&mut retry, &positions).await.unwrap(), held);
    }

    /// A chunk whose save fails is deferred like an unread one, and the
    /// attempt goes on instead of failing; once the save can be made, the
    /// events resolve.
    #[tokio::test]
    async fn a_failed_save_defers_its_chunk() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        // Install the failure before the attempt. DDL inside the RPC
        // handler competes with the save for connections and its deadline.
        // A sequence records a save attempt even when the constraint rolls it back.
        sqlx::raw_sql(
            "CREATE SEQUENCE shop.save_attempt;
             ALTER TABLE shop.collection_event_tx ADD CONSTRAINT refuse
             CHECK (NOT resolved OR nextval('shop.save_attempt') < 0) NOT VALID",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        assert!(!chain.tx_asked.lock().unwrap().is_empty());
        let attempted: bool = sqlx::query_scalar("SELECT is_called FROM shop.save_attempt")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(attempted, "the resolved rows reached the failing save");
        let deferred = tx_rows(&pool).await;
        assert_eq!(deferred.len(), 5);
        assert!(
            deferred.iter().all(|r| !r.3 && r.4 == 1),
            "deferred: {deferred:?}"
        );
        sqlx::query("ALTER TABLE shop.collection_event_tx DROP CONSTRAINT refuse")
            .execute(&pool)
            .await
            .unwrap();
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 5);
    }

    /// A position answered with another transaction's hash (a block
    /// reorganised past it, or a wrong position) is not taken.
    #[tokio::test]
    async fn a_position_answered_with_another_hash_is_not_taken() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let hash = fixture_hash(&fixture, "0x3c860d157e");
        chain
            .impostors
            .lock()
            .unwrap()
            .insert(hash.clone(), format!("0x{:064x}", 7));
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            4
        );
        let left: Vec<(Option<String>, i32)> = tx_rows(&pool)
            .await
            .into_iter()
            .filter(|r| !r.3)
            .map(|(_, _, h, _, a)| (h, a))
            .collect();
        assert_eq!(left, [(Some(hash), 1)]);
    }

    /// Transactions the endpoint cannot answer, whose block's logs it fails,
    /// or whose whole request fails (a transport error), go behind the
    /// others instead of holding them, wait before their next read, and keep
    /// only their own collection's curations unknown, even in a read that
    /// asks for several. A rescue that is no curation (`OLDER`'s, without
    /// its `AddItem`) never holds a read, nor does a `SetApproved` past the
    /// start.
    #[tokio::test]
    async fn an_unreadable_transaction_goes_behind_the_others() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut txs = fixture["transactions"].clone();
        txs.as_object_mut()
            .unwrap()
            .retain(|hash, _| !hash.starts_with("0x08a1d330"));
        let (url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        chain.failing.lock().unwrap().insert(97_780_435);
        chain.poison.lock().unwrap().insert(97_732_808);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let long = std::time::Duration::from_secs(60);
        let mut passes = Vec::new();
        for _ in 0..5 {
            passes.push(
                resolve_curators_within(&pool, &rpc, 1, 10, long)
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(
            passes,
            [0, 2, 0, 0, 0],
            "the oldest fails, the rest still go, and the failed ones wait"
        );
        let tried = || async {
            tx_rows(&pool)
                .await
                .into_iter()
                .map(|(b, _, _, r, a)| (b, r, a))
                .collect::<Vec<(i64, bool, i32)>>()
        };
        assert_eq!(
            tried().await,
            [
                (97_163_148, false, 1),
                (97_732_792, true, 0),
                (97_732_792, true, 0),
                (97_732_808, false, 1),
                (97_780_435, false, 1),
            ]
        );
        // Once their retries are due, the failures take turns.
        retry_now(&pool).await;
        assert_eq!(
            resolve_curators_within(&pool, &rpc, 1, 10, long)
                .await
                .unwrap(),
            0
        );
        assert_eq!(tried().await[0], (97_163_148, false, 2));
        assert_eq!(
            latest_at(&pool, CREATED, 97_780_000).await,
            Some(Some(subgraph_curation(&fixture, "-9")))
        );
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        assert_eq!(latest_at(&pool, OLDER, 97_895_000).await, Some(None));
        // Asked together, each collection is answered on its own.
        let mut conn = pool.acquire().await.unwrap();
        let both = curations::latest_curations(
            &mut conn,
            137,
            &[CREATED.to_string(), OLDER.to_string()],
            97_895_000,
        )
        .await
        .unwrap();
        drop(conn);
        assert_eq!(both[CREATED], curations::Newest::Unknown);
        assert_eq!(both[OLDER], curations::Newest::Uncurated);
        chain.failing.lock().unwrap().clear();
        chain.poison.lock().unwrap().clear();
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 2);
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
    }

    /// On a slow endpoint without batches, an attempt starts no chunk past
    /// its budget and keeps what it read; the next attempts go on from
    /// there.
    #[tokio::test]
    async fn a_slow_endpoint_resolves_within_the_budget_over_several_attempts() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let c = "0x00000000000000000000000000000000000000c1";
        let rows: Vec<CollectionEvent> = (1..=12u8)
            .map(|n| CollectionEvent {
                block_number: 1_000 + i64::from(n),
                log_index: 0,
                block_time: 1_000 + i64::from(n),
                kind: KIND_SET_APPROVED,
                contract_address: c.into(),
                flag: Some(true),
                tx_hash: Some(format!("0x{n:064x}")),
                ..Default::default()
            })
            .collect();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &rows)
            .await
            .unwrap();
        drop(conn);
        let committee = format!("0x81c9308e{}", "00".repeat(32));
        let mut txs = serde_json::Map::new();
        for r in &rows {
            txs.insert(
                r.tx_hash.clone().unwrap(),
                json!({ "from": format!("0x{:040x}", 0xc0), "input": committee }),
            );
        }
        let (url, chain) = curation_rpc(Value::Object(txs), logs_of(&rows)).await;
        chain
            .batchless
            .store(true, std::sync::atomic::Ordering::SeqCst);
        chain
            .delay_ms
            .store(200, std::sync::atomic::Ordering::SeqCst);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // Two events a chunk: two logs and two transactions, one request
        // each, 800 ms at least. The reads stop at 2.7 s, so the six chunks'
        // 4.8 s of reads never fit one attempt (nor the bound on its time
        // below), while the first chunk leaves about 1.9 s for the
        // selection, the saves and a slow runner; each request may wait 1 s,
        // and a chunk the deadline cuts has 300 ms to save. A chunk cut short
        // then waits for its retry (made due between attempts here).
        let budget = std::time::Duration::from_secs(3);
        let mut passes = Vec::new();
        while passes.iter().sum::<usize>() < 12 && passes.len() < 12 {
            let started = std::time::Instant::now();
            passes.push(
                resolve_curators_within(&pool, &rpc, 200, 2, budget)
                    .await
                    .unwrap(),
            );
            // The resolver stops its reads at the deadline itself; this bound
            // only catches work that overruns it afterwards, such as a save.
            assert!(
                started.elapsed() < budget + budget / 2,
                "an attempt took {:?}",
                started.elapsed()
            );
            retry_now(&pool).await;
        }
        assert_eq!(passes.iter().sum::<usize>(), 12, "{passes:?}");
        assert!((2..12).contains(&passes[0]), "{passes:?}");
    }

    /// Runs `work` on a paused clock that moves only when an endpoint
    /// announces a request it holds, by what `step` makes of the instant the
    /// clock paused at and the announcement, and how far the clock moved.
    /// `work` first runs at that instant, so a deadline it takes then and an
    /// end `step` measures from the same instant agree exactly, however long
    /// the runner took to pause the clock. A blocking task in flight keeps
    /// Tokio from moving the clock itself while PostgreSQL or a loopback
    /// request does real I/O, and bounds the whole run, every held request
    /// alike, to a minute.
    async fn held_clock<A, T>(
        announced: &mut tokio::sync::mpsc::UnboundedReceiver<A>,
        mut step: impl FnMut(tokio::time::Instant, A) -> std::time::Duration,
        work: impl std::future::Future<Output = T>,
    ) -> (T, std::time::Duration) {
        let (release, guard) = std::sync::mpsc::channel::<()>();
        let mut watchdog = tokio::task::spawn_blocking(move || {
            guard.recv_timeout(std::time::Duration::from_secs(60))
        });
        tokio::time::pause();
        let start = tokio::time::Instant::now();
        tokio::pin!(work);
        let out = loop {
            tokio::select! {
                out = &mut work => break out,
                Some(announcement) = announced.recv() => {
                    tokio::time::advance(step(start, announcement)).await;
                }
                _ = &mut watchdog => panic!("a held request was never released"),
            }
        };
        let moved = start.elapsed();
        tokio::time::resume();
        drop(release);
        assert!(matches!(
            watchdog.await.unwrap(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
        (out, moved)
    }

    /// `work` on a [`held_clock`] that moves to each reply the endpoints'
    /// [`Due`]s announce, a tick past it: timers fire on whole milliseconds,
    /// rounded up. A reply then takes its time on that clock alone, however
    /// slow the runner.
    async fn on_replies<T>(dues: &[&Due], work: impl std::future::Future<Output = T>) -> T {
        let (announce, mut announced) = tokio::sync::mpsc::unbounded_channel();
        for due in dues {
            *due.0.lock().unwrap() = Some(announce.clone());
        }
        let (out, _) = held_clock(
            &mut announced,
            |_, at: tokio::time::Instant| {
                (at + std::time::Duration::from_millis(1))
                    .saturating_duration_since(tokio::time::Instant::now())
            },
            work,
        )
        .await;
        for due in dues {
            *due.0.lock().unwrap() = None;
        }
        out
    }

    /// Advance only when the mock has received an RPC that will never reply.
    async fn resolve_with_held_requests(
        pool: &PgPool,
        rpc: &Rpc<'_>,
        chain: &CurationChain,
    ) -> usize {
        use tokio::time::{Duration, Instant};

        let (held, mut requests) = tokio::sync::mpsc::unbounded_channel();
        *chain.held_stall.lock().unwrap() = Some(held);
        let budget = CURATION_BUDGET;
        let tick = Duration::from_millis(1);
        let (resolved, elapsed) = held_clock(
            &mut requests,
            |paused, ()| {
                // Leave the last tenth of the gate for saving the observed
                // outcomes. The gate runs from the paused instant, as the
                // resolver's deadline does: an end taken off the running
                // clock before the pause falls short of the resolver's by
                // however long the runner took to pause it, and a held
                // request waiting for the resolver's end is never released.
                let reads_end = paused + budget - budget / 10 + tick;
                let step =
                    (budget / 3 + tick).min(reads_end.saturating_duration_since(Instant::now()));
                assert!(!step.is_zero(), "another RPC started after the read budget");
                step
            },
            resolve_curators_within(pool, rpc, TXS_PER_GATE, TXS_PER_CHUNK, budget),
        )
        .await;
        assert!(
            elapsed > Duration::ZERO && elapsed <= budget,
            "held the gate for {elapsed:?}"
        );
        resolved.unwrap()
    }

    /// An endpoint that stalls (each answer longer than the whole budget)
    /// holds the gate for the budget only: the reads that timed out are
    /// deferred, the others are left as they were, and nothing resolves.
    #[tokio::test]
    async fn a_stalling_endpoint_holds_the_gate_for_the_budget_only() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let events = curation_rows(&fixture);
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &events)
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.stalled.lock().unwrap().extend(
            events
                .iter()
                .map(|event| u64::try_from(event.block_number).unwrap()),
        );
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(resolve_with_held_requests(&pool, &rpc, &chain).await, 0);
        let rows = tx_rows(&pool).await;
        assert!(
            rows.iter().all(|r| !r.3 && r.4 <= 1)
                && rows.iter().any(|r| r.4 == 1)
                && rows.iter().any(|r| r.4 == 0),
            "the stalled reads deferred, nothing resolved: {rows:?}"
        );
    }

    /// A read names the chain the collections index walks on `matic`: any
    /// other, or none, is refused rather than read with another chain's
    /// rescue start. A collection is matched whatever its case, and
    /// answered under the caller's spelling.
    #[tokio::test]
    async fn a_read_checks_its_chain_and_takes_any_case() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        let asked = [CREATED.to_string()];
        match curations::latest_curations(&mut conn, 137, &asked, 97_895_000).await {
            Err(curations::CurationsError::Chain {
                asked: 137,
                walked: None,
            }) => {}
            other => panic!("no cursor: {other:?}"),
        }
        bind_collections_cursor(&pool, 80_002).await;
        match curations::latest_curations(&mut conn, 137, &asked, 97_895_000).await {
            Err(curations::CurationsError::Chain {
                asked: 137,
                walked: Some(80_002),
            }) => {}
            other => panic!("another chain: {other:?}"),
        }
        bind_collections_cursor(&pool, 137).await;
        drop(conn);
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            5
        );
        let checksummed = "0x5F255679f7192BAe8440746311757C4a5F752107".to_string();
        assert_eq!(checksummed.to_ascii_lowercase(), CREATED);
        let mut conn = pool.acquire().await.unwrap();
        let read = curations::latest_curations(
            &mut conn,
            137,
            &[checksummed.clone(), CREATED.to_string()],
            97_895_000,
        )
        .await
        .unwrap();
        let newest = curations::Newest::Curated(subgraph_curation(&fixture, "-8"));
        assert_eq!(read[&checksummed], newest);
        assert_eq!(read[CREATED], newest);
    }

    /// At the gate's page and chunk sizes, a block whose `eth_getLogs`
    /// stalls past its request cap fails only its own
    /// event: the events read with it in the same chunk resolve within the
    /// budget, so the other collection's read is answered.
    #[tokio::test]
    async fn a_stalled_block_does_not_withhold_its_chunk_mates() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.stalled.lock().unwrap().insert(97_163_148);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let mut passes = Vec::new();
        for _ in 0..3 {
            passes.push(resolve_with_held_requests(&pool, &rpc, &chain).await);
            retry_now(&pool).await;
        }
        assert_eq!(passes, [4, 0, 0]);
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
        let left: Vec<(i64, i32)> = tx_rows(&pool)
            .await
            .into_iter()
            .filter(|r| !r.3)
            .map(|(b, _, _, _, a)| (b, a))
            .collect();
        assert_eq!(left, [(97_163_148, 3)]);
    }

    /// On a healthy endpoint without batches, a chunk whose reads take
    /// longer than the budget saves what it read before the deadline and
    /// keeps each transaction's position it found, so every attempt makes
    /// progress.
    #[tokio::test]
    async fn a_slow_healthy_endpoint_makes_progress_within_the_budget() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain
            .batchless
            .store(true, std::sync::atomic::Ordering::SeqCst);
        chain
            .delay_ms
            .store(600, std::sync::atomic::Ordering::SeqCst);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // Four blocks' logs and four transactions, one 600 ms request each,
        // 4.8 s, take longer than the reads' 4.14 s window (the
        // budget's last tenth is kept for the save), so the first attempt is
        // always cut short; its logs and first transaction leave about 1.1 s
        // of that window for the selection and a slow runner. Each request
        // may wait a third of the budget, about 1.5 s, so a slow answer is
        // not a failed one.
        let budget = std::time::Duration::from_millis(4_600);
        let mut passes = Vec::new();
        while passes.iter().sum::<usize>() < 5 && passes.len() < 4 {
            passes.push(
                resolve_curators_within(&pool, &rpc, TXS_PER_GATE, TXS_PER_CHUNK, budget)
                    .await
                    .unwrap(),
            );
            retry_now(&pool).await;
        }
        assert_eq!(passes.iter().sum::<usize>(), 5, "{passes:?}");
        assert!(passes[0] > 0 && passes.len() > 1, "{passes:?}");
        let mut asked = chain.asked.lock().unwrap().clone();
        asked.sort_unstable();
        asked.dedup();
        assert_eq!(
            chain.asked.lock().unwrap().len(),
            asked.len(),
            "a found position is kept: each block's logs read once"
        );
        assert!(
            tx_rows(&pool).await.iter().all(|r| r.4 == 0),
            "a read the deadline cut short defers nothing"
        );
    }

    /// The chain check and the rows come from one snapshot: a reader that
    /// took its snapshot before another chain's binding and event were
    /// committed answers from that snapshot alone, never the new event
    /// under the old chain's rules.
    #[tokio::test]
    async fn the_walked_chain_and_the_rows_share_one_snapshot() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        bind_collections_cursor(&pool, 137).await;
        // The cursor read waits on a lock the writer holds, once the
        // reader's statement has its snapshot.
        sqlx::raw_sql(
            "ALTER TABLE shop.chain_cursor RENAME TO held_cursor; \
             CREATE FUNCTION shop.held(bigint) RETURNS bigint LANGUAGE plpgsql VOLATILE AS \
               $$ BEGIN PERFORM pg_advisory_xact_lock(2996, 481); RETURN $1; END $$; \
             CREATE VIEW shop.chain_cursor AS \
               SELECT indexer, network, shop.held(chain_id) AS chain_id FROM shop.held_cursor",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(2996, 481)")
            .execute(&mut *writer)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let reader_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let reader = tokio::spawn(async move {
            curations::latest_curations(&mut conn, 137, &[CREATED.to_owned()], 10_000_000).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let waits: bool =
                    sqlx::query_scalar("SELECT pg_backend_pid() = ANY(pg_blocking_pids($1))")
                        .bind(reader_pid)
                        .fetch_one(&mut *writer)
                        .await
                        .unwrap();
                if waits {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the reader waits on the cursor read");
        sqlx::query(
            "UPDATE shop.held_cursor SET chain_id = 80002 WHERE indexer = 'collections' AND network = 'matic'",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, contract_address, flag) \
             VALUES ('matic', 10000000, 1, 1, 'set_approved', $1, true)",
        )
        .bind(CREATED)
        .execute(&mut *writer)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved, curator) \
             VALUES ('matic', 10000000, 1, $1, 0, true, $2)",
        )
        .bind(format!("0x{:064x}", 7))
        .bind(OLDER)
        .execute(&mut *writer)
        .await
        .unwrap();
        writer.commit().await.unwrap();
        let read = reader.await.unwrap().unwrap();
        assert_eq!(read[CREATED], curations::Newest::Uncurated, "{read:?}");
    }

    /// Two `SetApproved` events in block 100 (CREATED's at log 8, hash 11;
    /// OLDER's at log 7, hash 22), whose transactions an endpoint first
    /// placed wrong: CREATED's at index 0. An attempt against an endpoint
    /// that knows neither transaction keeps that index on CREATED's row.
    /// Then the endpoint recovers: CREATED's transaction at index 1, OLDER's
    /// at 0, each a committee call by its collection. With `second`, OLDER's
    /// event is walked too; with `vacated`, the chain holds no transaction at
    /// index 0 at all.
    async fn misplaced_position(second: bool, vacated: bool) -> Option<(PgPool, String)> {
        let pool = crate::db::scratch::isolated_pool(2).await?;
        let rows = [(8, CREATED, 11u64), (7, OLDER, 22u64)].map(|(log, collection, hash)| {
            CollectionEvent {
                block_number: 100,
                log_index: log,
                block_time: 100,
                kind: KIND_SET_APPROVED,
                contract_address: collection.into(),
                flag: Some(true),
                tx_hash: Some(format!("0x{hash:064x}")),
                ..Default::default()
            }
        });
        let http = crate::http::Outbound::for_tests();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &rows[..1])
            .await
            .unwrap();
        drop(conn);
        let (unknowing, _) = curation_rpc(json!({}), logs_of(&rows[..1])).await;
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &unknowing))
                .await
                .unwrap(),
            0
        );
        let kept: Option<i32> =
            sqlx::query_scalar("SELECT tx_index FROM shop.collection_event_tx WHERE log_index = 8")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(kept, Some(0), "the index found, kept");
        if second {
            let mut conn = pool.acquire().await.unwrap();
            insert_events(&mut conn, ChainNet::Matic, &rows[1..])
                .await
                .unwrap();
        }
        let mut logs = logs_of(if vacated { &rows[..1] } else { &rows[..] });
        logs[0]["transactionIndex"] = json!("0x1");
        let mut txs = json!({});
        for row in &rows {
            txs[row.tx_hash.as_deref().unwrap()] = json!({
                "from": row.contract_address,
                "input": format!("0x81c9308e{}", "00".repeat(96)),
            });
        }
        retry_now(&pool).await;
        Some((pool, curation_rpc(txs, logs).await.0))
    }

    /// A kept index that now gives another transaction, or none, is
    /// forgotten, and the next attempt finds the event in the logs again and
    /// resolves it.
    #[tokio::test]
    async fn a_kept_position_that_moved_is_found_again() {
        for vacated in [false, true] {
            let Some((pool, url)) = misplaced_position(false, vacated).await else {
                return;
            };
            assert_found_again(&pool, &url).await;
        }
    }

    async fn assert_found_again(pool: &PgPool, url: &str) {
        let pool = pool.clone();
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, url);
        let mut passes = Vec::new();
        for _ in 0..3 {
            passes.push(resolve_curators(&pool, &rpc).await.unwrap());
            retry_now(&pool).await;
        }
        assert_eq!(passes, [0, 1, 0]);
        assert_eq!(
            latest_at(&pool, CREATED, 100)
                .await
                .flatten()
                .map(|c| c.curator),
            Some(CREATED.to_string())
        );
    }

    /// Events at one position share its read, but each takes it only for its
    /// own transaction: OLDER's resolves, and CREATED's, whose kept index now
    /// gives OLDER's transaction, never takes OLDER's curator.
    #[tokio::test]
    async fn events_at_one_position_each_take_only_their_own_transaction() {
        let Some((pool, url)) = misplaced_position(true, false).await else {
            return;
        };
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            1
        );
        assert_eq!(latest_at(&pool, CREATED, 100).await, None);
        assert_eq!(
            latest_at(&pool, OLDER, 100)
                .await
                .flatten()
                .map(|c| c.curator),
            Some(OLDER.to_string())
        );
        retry_now(&pool).await;
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            latest_at(&pool, CREATED, 100)
                .await
                .flatten()
                .map(|c| c.curator),
            Some(CREATED.to_string())
        );
    }

    /// The collections subgraph behind the curation repair's tests: its
    /// deployment, the block it answers `_meta` at (number, hash), whether it
    /// reports indexing errors, its curations (GraphQL shape, by id), the
    /// block hashes it names by height, and how it misbehaves.
    #[derive(Default)]
    struct GraphChain {
        /// When its delayed replies are due.
        due: Due,
        /// A height whose `_meta` it refuses, with GraphQL errors, in any
        /// query naming it (0: none).
        refuse_height: std::sync::atomic::AtomicU64,
        /// Every `_meta` by height refused, as a gateway in an outage does.
        refuse_heights: std::sync::atomic::AtomicBool,
        /// Every `_meta` by height answered with a null hash, as graph-node
        /// has answered.
        null_hashes: std::sync::atomic::AtomicBool,
        /// A successor's arrival right before a pin read is refused, once:
        /// the walk's epoch raised and [`SUCCESSOR`] written.
        before_refusal: std::sync::Mutex<Option<PgPool>>,
        /// Statements run once, as the next read at a hash arrives, before
        /// it is answered or fails: another worker's writes in the middle of
        /// this attempt's read.
        meanwhile: std::sync::Mutex<Option<(PgPool, Vec<String>)>>,
        deployment: String,
        at: (i64, String),
        errors: bool,
        curations: Vec<Value>,
        hashes: HashMap<i64, String>,
        /// The deployment and the indexing errors its `_meta` by height
        /// reports, when not `deployment` and `errors`.
        numbered: Option<(String, bool)>,
        /// How a curations page comes back broken: `"no list"`, `"out of
        /// order"` or `"unidentifiable"` (a curation whose id names no event).
        page_fault: std::sync::Mutex<Option<&'static str>>,
        /// Older blocks (number, hash) it also answers at, as a subgraph
        /// that has indexed past them does.
        also: Vec<(i64, String)>,
        /// Milliseconds each `_meta` by height takes.
        numbered_delay: std::sync::atomic::AtomicU64,
        /// Milliseconds every answer takes.
        read_delay: std::sync::atomic::AtomicU64,
        stall: std::sync::atomic::AtomicBool,
        fail: std::sync::atomic::AtomicBool,
        calls: std::sync::Mutex<usize>,
    }

    async fn graph_rpc(chain: GraphChain) -> (String, Arc<GraphChain>) {
        use axum::{Json, extract::State, response::IntoResponse, routing::post};
        use std::sync::atomic::Ordering;
        async fn handle(
            State(chain): State<Arc<GraphChain>>,
            Json(body): Json<Value>,
        ) -> axum::response::Response {
            *chain.calls.lock().unwrap() += 1;
            if body["query"]
                .as_str()
                .is_some_and(|q| q.contains("block: { hash: $h }"))
            {
                let meanwhile = chain.meanwhile.lock().unwrap().take();
                if let Some((pool, statements)) = meanwhile {
                    for statement in statements {
                        sqlx::query(sqlx::AssertSqlSafe(statement))
                            .execute(&pool)
                            .await
                            .unwrap();
                    }
                }
            }
            chain
                .due
                .wait(chain.read_delay.load(Ordering::SeqCst))
                .await;
            if chain.stall.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            if chain.fail.load(Ordering::SeqCst) {
                return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            let query = body["query"].as_str().unwrap_or_default();
            let refused = chain.refuse_height.load(Ordering::SeqCst);
            if (refused != 0 && query.contains(&format!("b{refused}:")))
                || (chain.refuse_heights.load(Ordering::SeqCst)
                    && query.contains("_meta(block: { number:"))
            {
                return Json(json!({ "errors": [{ "message": "historical block unavailable" }] }))
                    .into_response();
            }
            let vars = &body["variables"];
            // The block a query is answered at: the one it names by hash,
            // if served, else the newest.
            let at = if query.contains("block: { hash: $h }") {
                let asked = vars["h"].as_str().unwrap_or_default();
                match std::iter::once(&chain.at)
                    .chain(&chain.also)
                    .find(|(_, hash)| hash == asked)
                {
                    Some(at) => at.clone(),
                    None => {
                        let successor = chain.before_refusal.lock().unwrap().take();
                        if let Some(pool) = successor {
                            for statement in [RAISE_EPOCH, SUCCESSOR] {
                                sqlx::query(statement).execute(&pool).await.unwrap();
                            }
                        }
                        return Json(json!({ "errors": [{ "message": "block not found" }] }))
                            .into_response();
                    }
                }
            } else {
                chain.at.clone()
            };
            let meta = || {
                json!({ "deployment": chain.deployment, "hasIndexingErrors": chain.errors,
                        "block": { "number": at.0, "hash": at.1 } })
            };
            let data = if query.contains("curations(") {
                let last = vars["last"].as_str().unwrap_or_default();
                let n = usize::try_from(vars["n"].as_u64().unwrap_or(1000)).unwrap();
                let mut page: Vec<Value> = chain
                    .curations
                    .iter()
                    .filter(|c| c["id"].as_str().unwrap() > last)
                    .take(n)
                    .cloned()
                    .collect();
                match *chain.page_fault.lock().unwrap() {
                    Some("no list") => {
                        return Json(json!({ "data": { "_meta": meta(), "curations": null } }))
                            .into_response();
                    }
                    Some("out of order") => page.reverse(),
                    Some("unidentifiable") => page.push(json!({ "id": "zz-not-a-curation" })),
                    _ => {}
                }
                json!({ "_meta": meta(), "curations": page })
            } else if query.contains("block: { hash: $h }") || query.contains("_meta {") {
                json!({ "_meta": meta() })
            } else {
                let delay = chain.numbered_delay.load(Ordering::SeqCst);
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                }
                let mut out = serde_json::Map::new();
                for part in query.split("b").skip(1) {
                    let Some(n) = part
                        .split(':')
                        .next()
                        .and_then(|n| n.trim().parse::<i64>().ok())
                    else {
                        continue;
                    };
                    out.insert(
                        format!("b{n}"),
                        match chain.hashes.get(&n) {
                            Some(hash) => {
                                let (deployment, errors) = chain
                                    .numbered
                                    .clone()
                                    .unwrap_or((chain.deployment.clone(), chain.errors));
                                let hash =
                                    (!chain.null_hashes.load(Ordering::SeqCst)).then_some(hash);
                                json!({ "deployment": deployment, "hasIndexingErrors": errors,
                                        "block": { "number": n, "hash": hash } })
                            }
                            None => json!({ "block": null }),
                        },
                    );
                }
                Value::Object(out)
            };
            Json(json!({ "data": data })).into_response()
        }
        let chain = Arc::new(chain);
        let app = axum::Router::new()
            .route("/", post(handle))
            .with_state(chain.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, chain)
    }

    /// The pinned checkpoint of the repair's tests: a collections walk
    /// window end past every fixture log, at or below the finalized block.
    const PIN: (i64, &str) = (
        97_900_000,
        "0x00000000000000000000000000000000000000000000000000000000000ab1e5",
    );
    const FINALIZED: u64 = 97_950_000;

    /// The fixture's subgraph curations in the subgraph's GraphQL shape,
    /// sorted by id as the subgraph pages them.
    fn graph_curations(fixture: &Value) -> Vec<Value> {
        let mut out: Vec<Value> = fixture["curations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                json!({ "id": c["id"], "txHash": c["txHash"], "isApproved": c["isApproved"],
                        "timestamp": c["timestamp"], "curator": { "id": c["curator"] },
                        "collection": { "id": c["collection"] } })
            })
            .collect();
        out.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        out
    }

    /// The real fixture walked before `collection_event_tx` existed: its
    /// events without rows, the collections cursor bound and its checkpoint
    /// at [`PIN`].
    async fn pre_upgrade(pool: &PgPool, fixture: &Value) {
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(fixture))
            .await
            .unwrap();
        drop(conn);
        sqlx::query("DELETE FROM shop.collection_event_tx")
            .execute(pool)
            .await
            .unwrap();
        bind_collections_cursor(pool, 137).await;
        sqlx::query(
            "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
             VALUES ('collections', 'matic', $1, $2, 0)",
        )
        .bind(PIN.0)
        .bind(PIN.1)
        .execute(pool)
        .await
        .unwrap();
    }

    fn graph_of(fixture: &Value) -> GraphChain {
        GraphChain {
            deployment: "QmDeployment".into(),
            at: (PIN.0, PIN.1.into()),
            curations: graph_curations(fixture),
            ..Default::default()
        }
    }

    async fn repair(
        pool: &PgPool,
        rpc_url: &str,
        graph_url: &str,
        page: i64,
    ) -> super::super::curation_attestation::Attested {
        repair_pages(pool, rpc_url, graph_url, page, usize::MAX).await
    }

    async fn repair_pages(
        pool: &PgPool,
        rpc_url: &str,
        graph_url: &str,
        page: i64,
        pages: usize,
    ) -> super::super::curation_attestation::Attested {
        repair_within(
            pool,
            rpc_url,
            graph_url,
            page,
            pages,
            std::time::Duration::from_secs(5),
        )
        .await
    }

    async fn repair_within(
        pool: &PgPool,
        rpc_url: &str,
        graph_url: &str,
        page: i64,
        pages: usize,
        budget: std::time::Duration,
    ) -> super::super::curation_attestation::Attested {
        let index = crate::chain_index::ChainIndex::new(
            crate::http::Outbound::for_tests(),
            crate::chain_index::IndexSettings::for_tests(),
        );
        index.allow_loopback_for_tests();
        let http = crate::http::Outbound::for_tests();
        super::super::curation_attestation::attest_within(
            pool,
            &Rpc::at(&http, rpc_url),
            Some(super::super::curation_attestation::Graph {
                index: &index,
                url: graph_url,
            }),
            FINALIZED,
            budget,
            page,
            pages,
        )
        .await
        .unwrap()
    }

    /// The repair's scan id.
    async fn scan_id(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT scan_id FROM shop.curation_attestation")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// The reasons recorded for the disagreements, by event.
    async fn reasons(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT reason FROM shop.curation_disagreement ORDER BY block_number, log_index",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// Another worker's scan, 99, after two failures in a row, backed off a
    /// minute, with no search mark.
    const SUCCESSOR: &str = "INSERT INTO shop.curation_attestation (network, scan_id, failures, retry_after) \
                             VALUES ('matic', 99, 2, timezone('UTC', now()) + interval '1 minute') \
                             ON CONFLICT (network) DO UPDATE SET scan_id = 99, pin_below = NULL, failures = 2, \
                                 retry_after = EXCLUDED.retry_after";

    /// A rewind's mark on the collections walk: its epoch raised.
    const RAISE_EPOCH: &str = "INSERT INTO shop.collection_walk (network, epoch) VALUES ('matic', 1) \
         ON CONFLICT (network) DO UPDATE SET epoch = shop.collection_walk.epoch + 1";

    async fn counts(pool: &PgPool) -> curations::RepairCounts {
        let mut conn = pool.acquire().await.unwrap();
        curations::repair_counts(&mut conn, 137, 97_895_000)
            .await
            .unwrap()
    }

    async fn disagreements(pool: &PgPool) -> Vec<(i64, i32)> {
        sqlx::query_as(
            "SELECT block_number, log_index FROM shop.curation_disagreement ORDER BY 1, 2",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// Both stacks agree: each candidate the walk stored before the table
    /// gets its row, resolved, with the walk's own hash and the subgraph's
    /// curator, page by page; OLDER's curation, whose event is no candidate
    /// here, is ignored.
    #[tokio::test]
    async fn the_repair_writes_what_the_subgraph_and_the_chain_agree_on() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let walked: Vec<(i64, i32, String)> = sqlx::query_as(
            "SELECT block_number, log_index, tx_hash FROM shop.collection_event_tx ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        sqlx::query("DELETE FROM shop.collection_event")
            .execute(&pool)
            .await
            .unwrap();
        pre_upgrade(&pool, &fixture).await;
        assert_eq!(counts(&pool).await.rowless, 3);
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        let done = repair(&pool, &rpc_url, &graph_url, 2).await;
        assert_eq!((done.confirmed, done.disagreed), (3, 0), "{done:?}");
        let repaired: Vec<(i64, i32, String)> = sqlx::query_as(
            "SELECT block_number, log_index, tx_hash FROM shop.collection_event_tx WHERE resolved ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let candidates: Vec<(i64, i32, String)> = walked
            .into_iter()
            .filter(|(b, ..)| [97_732_792, 97_780_435].contains(b))
            .collect();
        assert_eq!(repaired, candidates);
        assert_eq!(counts(&pool).await, curations::RepairCounts::default());
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 2).await,
            Default::default()
        );
    }

    /// Another branch's log at an event's position (the same payload under
    /// another transaction), or a curator the chain's transaction does not
    /// name: no row, a recorded disagreement, and the collection unknown.
    #[tokio::test]
    async fn the_repair_writes_nothing_the_stacks_disagree_on() {
        let fixture = curation_fixture();
        for case in ["another transaction", "another curator"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut logs = curation_logs_of(&fixture);
            let mut txs = fixture["transactions"].clone();
            let later = fixture_hash(&fixture, "0x3c860d157e");
            if case == "another transaction" {
                let foreign = format!("0x{:064x}", 12_345);
                for l in &mut logs {
                    if hex_field(l, "blockNumber") == Some(97_780_435) {
                        l["transactionHash"] = json!(foreign);
                    }
                }
                txs[&foreign] = txs[&later].clone();
            } else {
                txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
                txs[&later]["from"] = json!(format!("0x{:040x}", 0xbad));
            }
            let (rpc_url, _) = curation_rpc(txs, logs).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!((done.confirmed, done.disagreed), (2, 1), "{case}: {done:?}");
            assert_eq!(disagreements(&pool).await, [(97_780_435, 8)], "{case}");
            // Both observations, the chain's and the subgraph's.
            let reason = reasons(&pool).await.remove(0);
            let observed = if case == "another transaction" {
                [format!("0x{:064x}", 12_345), later.clone()]
            } else {
                [later.clone(), subgraph_curation(&fixture, "-8").curator]
            };
            for seen in observed {
                assert!(reason.contains(&seen), "{case}: {reason} lacks {seen}");
            }
            assert!(reason.starts_with("contradicts:"), "{case}: {reason}");
            assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None, "{case}");
            assert_eq!(
                latest_at(&pool, CREATED, 97_780_000).await,
                Some(Some(subgraph_curation(&fixture, "-9"))),
                "{case}"
            );
        }
    }

    /// A curation that names another block time for the event's collection
    /// and log index is no match: the event stays without a row, and once
    /// the subgraph proves its height, the negatives check reads the chain's
    /// curator against no curation, a disagreement. One whose approval
    /// contradicts the event is a disagreement.
    #[tokio::test]
    async fn the_repair_matches_a_curation_to_one_event_only() {
        let fixture = curation_fixture();
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for case in [
            "another time",
            "another time, its height proven",
            "another approval",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            for c in &mut graph.curations {
                if c["id"].as_str().unwrap().ends_with("-8") {
                    match case {
                        "another approval" => c["isApproved"] = json!(false),
                        _ => c["timestamp"] = json!("1795376124"),
                    }
                }
            }
            if case == "another time, its height proven" {
                graph.hashes.insert(97_780_435, block_hash.clone());
            }
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(done.confirmed, 2, "{case}: {done:?}");
            assert_eq!(counts(&pool).await.rowless, 1, "{case}");
            let why = reasons(&pool).await;
            match case {
                "another time" => assert!(why.is_empty(), "{case}: {why:?}"),
                "another time, its height proven" => assert!(
                    matches!(why.as_slice(), [r] if r.starts_with("contradicts:")
                        && r.ends_with("has no curation of this event")),
                    "{case}: {why:?}"
                ),
                _ => assert_eq!(why.len(), 1, "{case}: {why:?}"),
            }
        }
    }

    /// A subgraph that answers at another block, from another deployment
    /// mid-scan, or with indexing errors, attests nothing: no row, and the
    /// repair backs off on its own.
    #[tokio::test]
    async fn the_repair_trusts_only_the_pinned_view() {
        let fixture = curation_fixture();
        for case in ["another block", "indexing errors"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            match case {
                "another block" => graph.at.0 += 1,
                _ => graph.errors = true,
            }
            let (graph_url, _) = graph_rpc(graph).await;
            assert_eq!(
                repair(&pool, &rpc_url, &graph_url, 1000).await,
                Default::default(),
                "{case}"
            );
            assert_eq!(counts(&pool).await.rowless, 3, "{case}");
            let backed_off: bool = sqlx::query_scalar(
                "SELECT coalesce(bool_and(retry_after > timezone('UTC', now())), false) FROM shop.curation_attestation",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(backed_off || case == "another block", "{case}");
        }
    }

    /// A candidate whose transaction calls no committee function has no
    /// curation in the subgraph: once the scan is done, the subgraph's own
    /// block hash at its height must be the chain's, and the event is then
    /// resolved with no curator, so its collection reads as known. Another
    /// block hash leaves it unknown; a committee transaction the subgraph has
    /// no curation for is a disagreement.
    #[tokio::test]
    async fn the_repair_settles_a_noncommittee_event_against_the_subgraphs_block() {
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for case in ["same block", "another block", "a committee call"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            if case != "a committee call" {
                txs[&later]["input"] = json!("0xa9059cbb");
            }
            let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            graph
                .curations
                .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
            graph.hashes.insert(
                97_780_435,
                if case == "another block" {
                    format!("0x{:064x}", 1)
                } else {
                    block_hash.clone()
                },
            );
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            let newest = latest_at(&pool, CREATED, 97_895_000).await;
            match case {
                "same block" => {
                    assert_eq!((done.confirmed, done.negatives), (2, 1), "{done:?}");
                    assert_eq!(newest, Some(Some(subgraph_curation(&fixture, "-9"))));
                }
                "another block" => {
                    assert_eq!(
                        (done.confirmed, done.negatives, done.disagreed),
                        (2, 0, 1),
                        "{done:?}"
                    );
                    assert_eq!(newest, None);
                }
                _ => {
                    assert_eq!(
                        (done.confirmed, done.negatives, done.disagreed),
                        (2, 0, 1),
                        "{done:?}"
                    );
                    assert_eq!(newest, None);
                }
            }
        }
    }

    /// A rewind (the walk's epoch raised) between the confirmation's reads and
    /// its save writes nothing, and the next attempt, on the new epoch,
    /// confirms; two events of one transaction are each confirmed on their
    /// own log, so one without its log stays without a row.
    #[tokio::test]
    async fn the_repair_is_fenced_by_the_walk_and_by_each_events_log() {
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "INSERT INTO shop.collection_walk (network, epoch) VALUES ('matic', 1) \
                  ON CONFLICT (network) DO UPDATE SET epoch = shop.collection_walk.epoch + 1"
                    .into(),
            ],
        ));
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 0);
        assert_eq!(
            counts(&pool).await.rowless,
            3,
            "nothing written under the old epoch"
        );
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 3);

        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let logs: Vec<Value> = curation_logs_of(&fixture)
            .into_iter()
            .filter(|l| {
                !(hex_field(l, "blockNumber") == Some(97_732_792)
                    && hex_field(l, "logIndex") == Some(9))
            })
            .collect();
        let (rpc_url, _) = curation_rpc(fixture["transactions"].clone(), logs).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        let done = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((done.confirmed, done.disagreed), (2, 1), "{done:?}");
        assert_eq!(disagreements(&pool).await, [(97_732_792, 9)]);
    }

    /// The repair's failures are its own: a subgraph that stalls or fails
    /// costs the attempt at most its budget and backs the repair off, while
    /// the gate goes on; once due again, a working subgraph completes it.
    /// Without a subgraph, the repair does nothing.
    #[tokio::test]
    async fn the_repair_backs_off_on_its_own_and_resumes() {
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            super::super::curation_attestation::attest(
                &pool,
                &Rpc::at(&http, &rpc_url),
                None,
                FINALIZED
            )
            .await
            .unwrap(),
            Default::default()
        );
        let (graph_url, graph) = graph_rpc(graph_of(&fixture)).await;
        graph.stall.store(true, std::sync::atomic::Ordering::SeqCst);
        let started = std::time::Instant::now();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        let calls = *graph.calls.lock().unwrap();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        assert_eq!(
            *graph.calls.lock().unwrap(),
            calls,
            "backed off: not asked again"
        );
        graph
            .stall
            .store(false, std::sync::atomic::Ordering::SeqCst);
        graph.fail.store(true, std::sync::atomic::Ordering::SeqCst);
        sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
            .execute(&pool)
            .await
            .ok();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        graph.fail.store(false, std::sync::atomic::Ordering::SeqCst);
        sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
            .execute(&pool)
            .await
            .ok();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 3);
    }

    /// A kept index survives a failed transaction read (only another
    /// transaction, or none, forgets it); an answer carrying
    /// `"error": null` is no error; and a row written again while its failed
    /// read was in flight takes no deferral for it.
    #[tokio::test]
    async fn a_failed_read_keeps_the_index_and_defers_only_its_own_row() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut txs = fixture["transactions"].clone();
        txs.as_object_mut()
            .unwrap()
            .retain(|hash, _| !hash.starts_with("0x08a1d330"));
        let (url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        chain
            .null_error
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(
            resolve_curators(&pool, &rpc).await.unwrap(),
            4,
            "null errors read"
        );
        let kept = || async {
            sqlx::query_scalar::<_, Option<i32>>(
                "SELECT tx_index FROM shop.collection_event_tx WHERE block_number = 97163148",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        assert_eq!(kept().await, Some(33), "found in the logs, kept");
        chain.tx_errors.lock().unwrap().insert(97_163_148);
        retry_now(&pool).await;
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        assert_eq!(kept().await, Some(33), "a failed read keeps it");
        // A row written again while its failed read is in flight (an
        // `eth_getLogs` is needed to run the statement, so its index is
        // forgotten first).
        sqlx::query("UPDATE shop.collection_event_tx SET tx_index = NULL, attempts = 5 WHERE block_number = 97163148")
            .execute(&pool)
            .await
            .unwrap();
        retry_now(&pool).await;
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "UPDATE shop.collection_event_tx SET attempts = 0 WHERE block_number = 97163148"
                    .into(),
            ],
        ));
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 0);
        let attempts: i32 = sqlx::query_scalar(
            "SELECT attempts FROM shop.collection_event_tx WHERE block_number = 97163148",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(attempts, 0, "the row written meanwhile is not deferred");
    }

    /// Two curations attesting one event on different pages of the pinned
    /// view: no attestation is visible before the whole view is read, so a
    /// reader between the pages, and after a restart, sees the collection
    /// unknown; the event is one disagreement, and a scan read again keeps it
    /// one.
    #[tokio::test]
    async fn conflicting_attestations_across_pages_stay_one_disagreement() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut graph = graph_of(&fixture);
        let original = graph
            .curations
            .iter()
            .find(|c| c["id"].as_str().unwrap().ends_with("-8"))
            .unwrap()
            .clone();
        let mut twin = original.clone();
        // Its hash sorts after the original's, so "the first one wins"
        // would publish the original.
        let other = format!("0x{}", "f".repeat(64));
        twin["id"] = json!(format!("{CREATED}-{other}-8"));
        twin["txHash"] = json!(other);
        graph.curations.push(twin);
        graph
            .curations
            .sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let (graph_url, _) = graph_rpc(graph).await;
        // One page an attempt: the original on the first, the twin on a
        // later one.
        let first = repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await;
        assert_eq!((first.pages, first.confirmed), (1, 0));
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            None,
            "between pages"
        );
        let second = repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await;
        assert_eq!((second.pages, second.confirmed), (1, 0));
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            None,
            "after a restart"
        );
        let rest = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((rest.confirmed, rest.disagreed), (2, 1), "{rest:?}");
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        assert_eq!(
            counts(&pool).await.rowless,
            1,
            "the disputed event stays row-less"
        );
        // The scan read again, at a new pin: still one disagreement.
        sqlx::query(
            "UPDATE shop.curation_attestation SET negatives_at = timezone('UTC', now()) - interval '2 days'",
        )
        .execute(&pool)
        .await
        .unwrap();
        repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        // The subgraph corrected: the next scan stages one curation of the
        // event, nothing of the last scan's, and confirms it.
        sqlx::query(
            "UPDATE shop.curation_attestation SET negatives_at = timezone('UTC', now()) - interval '2 days'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        let done = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((done.confirmed, done.disagreed), (1, 0), "{done:?}");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// The startup check: only a node that owns the Polygon catalogue
    /// without a collections subgraph warns, and only while row-less
    /// candidates remain (unresolved rows the resolver repairs itself),
    /// naming both counts.
    #[tokio::test]
    async fn the_startup_check_names_the_debt_of_an_owner_without_a_subgraph() {
        use super::super::curation_attestation::{source_warning_due, warn_without_source};
        assert!(source_warning_due(true, None));
        assert!(source_warning_due(true, Some("")));
        assert!(!source_warning_due(true, Some("https://subgraph.example")));
        assert!(!source_warning_due(false, None));
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        assert_eq!(warn_without_source(&pool).await, None, "no debt");
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        assert_eq!(
            warn_without_source(&pool).await,
            None,
            "unresolved only: the resolver repairs them over the RPC"
        );
        sqlx::query("DELETE FROM shop.collection_event_tx")
            .execute(&pool)
            .await
            .unwrap();
        let rowless = warn_without_source(&pool).await.unwrap();
        assert_eq!(
            (rowless.rowless, rowless.unresolved),
            (3, 0),
            "row-less only"
        );
    }

    /// The pre-upgrade window follows the chain the walk is bound to: a
    /// block below mainnet's rescue start is debt on 137, and none on Amoy,
    /// whose own walk starts below it and wrote the row itself.
    #[tokio::test]
    async fn the_repair_window_follows_the_walked_chain() {
        use super::super::curation_attestation::warn_without_source;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO shop.collection_event \
                 (network, block_number, log_index, block_time, kind, contract_address, flag) \
             VALUES ('matic', 10000000, 0, 1, 'set_approved', $1, true)",
        )
        .bind(CREATED)
        .execute(&pool)
        .await
        .unwrap();
        let bound_to = |chain: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO shop.chain_cursor \
                         (indexer, network, start_block, last_block, full_history, chain_id) \
                     VALUES ('collections', 'matic', 1, 10000000, true, $1) \
                     ON CONFLICT (indexer, network) DO UPDATE SET chain_id = EXCLUDED.chain_id",
                )
                .bind(chain)
                .execute(&pool)
                .await
                .unwrap();
                warn_without_source(&pool).await
            }
        };
        assert_eq!(bound_to(137).await.map(|c| c.rowless), Some(1));
        assert_eq!(
            bound_to(80_002).await,
            None,
            "Amoy's walk starts below that block and wrote its row"
        );
    }

    /// A curation the repair cannot read is never taken for an absent one.
    /// One whose id still names an event disputes that event, so a
    /// well-formed curation of it on another page publishes nothing. A page
    /// without a curations list, out of id order, or with a curation that
    /// names no event is no page: the scan keeps its position and backs off,
    /// and goes on once the subgraph answers whole again.
    #[tokio::test]
    async fn an_unreadable_curation_is_never_taken_for_an_absent_one() {
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut graph = graph_of(&fixture);
        let mut twin = graph
            .curations
            .iter()
            .find(|c| c["id"].as_str().unwrap().ends_with("-8"))
            .unwrap()
            .clone();
        // Well-formed but for its curator, on a later page than the original.
        let other = format!("0x{}", "f".repeat(64));
        twin["id"] = json!(format!("{CREATED}-{other}-8"));
        twin["txHash"] = json!(other);
        twin["curator"] = Value::Null;
        graph.curations.push(twin);
        graph
            .curations
            .sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let (graph_url, _) = graph_rpc(graph).await;
        repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await;
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        let rest = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((rest.confirmed, rest.disagreed), (2, 1), "{rest:?}");
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        let reason = reasons(&pool).await.remove(0);
        assert!(
            reason.starts_with("malformed:") && reason.contains("no curator"),
            "{reason}"
        );

        for fault in ["no list", "out of order", "unidentifiable"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (graph_url, graph) = graph_rpc(graph_of(&fixture)).await;
            *graph.page_fault.lock().unwrap() = Some(fault);
            assert_eq!(
                repair(&pool, &rpc_url, &graph_url, 1000).await,
                Default::default(),
                "{fault}"
            );
            let (last_id, backed_off): (String, bool) = sqlx::query_as(
                "SELECT last_id, retry_after > timezone('UTC', now()) FROM shop.curation_attestation",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!((last_id.as_str(), backed_off), ("", true), "{fault}");
            assert_eq!(counts(&pool).await.rowless, 3, "{fault}");
            *graph.page_fault.lock().unwrap() = None;
            sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                .execute(&pool)
                .await
                .unwrap();
            assert_eq!(
                repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed,
                3,
                "{fault}"
            );
        }
    }

    /// A scan belongs to the walk it was pinned on. Once a rewind raises the
    /// walk's epoch, what the scan read is no longer used and a new scan is
    /// pinned: here at a checkpoint the subgraph does not serve, so nothing
    /// is confirmed from the old view; with the checkpoint served again, the
    /// new scan completes. An event replaced at its position with another
    /// block time while it was confirmed gets no row.
    #[tokio::test]
    async fn a_scan_is_bound_to_the_walk_it_was_pinned_on() {
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
            1
        );
        let checkpoint = "UPDATE shop.chain_checkpoint SET block_hash = $1 \
                          WHERE indexer = 'collections' AND network = 'matic'";
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(checkpoint)
            .bind(format!("0x{:064x}", 7))
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(RAISE_EPOCH).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        let done = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!(done.confirmed, 0, "the old pin confirmed: {done:?}");
        assert_eq!(counts(&pool).await.rowless, 3);
        sqlx::query(checkpoint)
            .bind(PIN.1)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1).await.confirmed, 3);

        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "UPDATE shop.collection_event SET block_time = block_time + 1 \
                 WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8"
                    .into(),
            ],
        ));
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!(done.confirmed, 2, "{done:?}");
        let replaced: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM shop.collection_event_tx \
                            WHERE block_number = 97780435 AND log_index = 8)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!replaced, "a row for the replaced event");

        // Another attempt pins meanwhile: this one writes nothing, and the
        // next goes on with the scan now current.
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        // The other pin covers the same candidates, under its own scan id.
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "UPDATE shop.curation_attestation SET scan_id = scan_id + 1".into(),
                "UPDATE shop.curation_attestation_covered SET scan_id = scan_id + 1".into(),
            ],
        ));
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 0);
        assert_eq!(counts(&pool).await.rowless, 3);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 3);

        // An event stored past the pin once the scan began is no candidate of
        // this scan: the curation it shares a key with attests only the
        // event in the view.
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
            1
        );
        sqlx::query(
            "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, \
                 contract_address, item_id, account, previous_account, flag, amount, max_supply, rarity, \
                 beneficiary, metadata, content_hash) \
             SELECT network, 97920000, log_index, block_time, kind, contract_address, item_id, account, \
                    previous_account, flag, amount, max_supply, rarity, beneficiary, metadata, '0xfeed' \
             FROM shop.collection_event WHERE block_number = 97732792 AND log_index = 9",
        )
        .execute(&pool)
        .await
        .unwrap();
        let past: Vec<(i64, i32)> = {
            let mut conn = pool.acquire().await.unwrap();
            curations::rowless_candidates(&mut conn, 137, FINALIZED as i64, 10)
                .await
                .unwrap()
                .into_iter()
                .map(|c| (c.block_number, c.log_index))
                .filter(|(b, _)| *b > PIN.0)
                .collect()
        };
        assert_eq!(past, [(97_920_000, 9)], "the copy is a candidate");
        let done = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((done.confirmed, done.disagreed), (3, 0), "{done:?}");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// The negatives check proves its own view: a block hash from another
    /// deployment, from one with indexing errors, or a malformed one settles
    /// nothing. The event stays unknown, with no disagreement, and is tried
    /// again on its own backoff.
    #[tokio::test]
    async fn the_negatives_check_proves_its_own_view() {
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for case in ["another deployment", "indexing errors", "a malformed hash"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            txs[&later]["input"] = json!("0xa9059cbb");
            let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            graph
                .curations
                .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
            graph.hashes.insert(
                97_780_435,
                match case {
                    "a malformed hash" => block_hash[..40].to_string(),
                    _ => block_hash.clone(),
                },
            );
            graph.numbered = match case {
                "another deployment" => Some(("QmForeign".into(), false)),
                "indexing errors" => Some(("QmDeployment".into(), true)),
                _ => None,
            };
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(
                (done.confirmed, done.negatives, done.disagreed),
                (2, 0, 0),
                "{case}: {done:?}"
            );
            assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None, "{case}");
            assert!(disagreements(&pool).await.is_empty(), "{case}");
            let (checked, deferred): (bool, i64) = sqlx::query_as(
                "SELECT (SELECT negatives_at IS NOT NULL FROM shop.curation_attestation), \
                        (SELECT count(*) FROM shop.curation_attestation_retry \
                         WHERE block_number = 97780435 AND log_index = 8)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!((checked, deferred), (false, 1), "{case}");
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            let checked: bool = sqlx::query_scalar(
                "SELECT negatives_at IS NOT NULL FROM shop.curation_attestation",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(!checked, "{case}: checked with a negative deferred");
            // Never proven, it still lets the next scan come: a day after
            // this one ended.
            sqlx::query(
                "UPDATE shop.curation_attestation \
                 SET finished_at = timezone('UTC', now()) - interval '2 days'",
            )
            .execute(&pool)
            .await
            .unwrap();
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            let scan: i64 = sqlx::query_scalar("SELECT scan_id FROM shop.curation_attestation")
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(scan, 2, "{case}: no new scan");
        }
    }

    /// Evidence missing for some events holds back no other. Positives whose
    /// transaction the endpoint cannot give are deferred on their own
    /// backoff, one event per round here, while a later positive, or an
    /// independent negative, is settled in the same attempt. Not due, they
    /// are not asked again; once due, they are read again and confirmed.
    #[tokio::test]
    async fn missing_evidence_holds_back_no_other_event() {
        let fixture = curation_fixture();
        let earlier = fixture_hash(&fixture, "0xeb17cbedea");
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for case in ["a later positive", "a negative"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            let mut graph = graph_of(&fixture);
            if case == "a negative" {
                txs[&later]["input"] = json!("0xa9059cbb");
                graph
                    .curations
                    .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
                graph.hashes.insert(97_780_435, block_hash.clone());
            }
            let whole = txs.clone();
            txs.as_object_mut().unwrap().remove(&earlier);
            let (rpc_url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1).await;
            assert_eq!(
                (done.confirmed + done.negatives, done.disagreed),
                (1, 0),
                "{case}: {done:?}"
            );
            let settled: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM shop.collection_event_tx \
                                WHERE block_number = 97780435 AND log_index = 8 AND resolved)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(settled, "{case}: held back");
            let deferred: Vec<(i64, i32, i32)> = sqlx::query_as(
                "SELECT block_number, log_index, attempts FROM shop.curation_attestation_retry \
                 ORDER BY 1, 2",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(
                deferred,
                [(97_732_792, 9, 1), (97_732_792, 10, 1)],
                "{case}"
            );
            assert!(disagreements(&pool).await.is_empty(), "{case}");
            let asked = chain.asked.lock().unwrap().len();
            assert_eq!(
                repair(&pool, &rpc_url, &graph_url, 1).await,
                Default::default(),
                "{case}: not due"
            );
            assert_eq!(
                chain.asked.lock().unwrap().len(),
                asked,
                "{case}: asked again before due"
            );
            sqlx::query(
                "UPDATE shop.curation_attestation_retry \
                 SET retry_after = timezone('UTC', now()) - interval '1 second'",
            )
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("UPDATE shop.curation_attestation SET debt_checked_at = NULL")
                .execute(&pool)
                .await
                .unwrap();
            let (rpc_url, _) = curation_rpc(whole, curation_logs_of(&fixture)).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1).await;
            assert_eq!(done.confirmed, 2, "{case}: {done:?}");
            assert_eq!(counts(&pool).await.rowless, 0, "{case}");
        }

        // The least tried first: an event tried five times waits behind the
        // fresh ones.
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 5).await.pages,
            5
        );
        sqlx::query(
            "INSERT INTO shop.curation_attestation_retry (network, block_number, log_index, attempts, retry_after) \
             VALUES ('matic', 97732792, 9, 5, timezone('UTC', now()) - interval '1 second')",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1).await.confirmed, 3);
        assert_eq!(
            *chain.asked.lock().unwrap(),
            [97_732_792, 97_780_435, 97_732_792]
        );
    }

    /// A disagreement is not final. The next scan reads the event again:
    /// while the stacks still disagree it stays one disagreement, and once
    /// they agree its row is written and the disagreement cleared with it.
    /// Before the next scan is due, it stands untouched.
    #[tokio::test]
    async fn a_disagreement_is_read_again_by_the_next_scan() {
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (good, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut txs = fixture["transactions"].clone();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
        txs[&later]["from"] = json!(OLDER);
        let (bad, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair(&pool, &bad, &graph_url, 1000).await.disagreed, 1);
        assert_eq!(
            repair(&pool, &good, &graph_url, 1000).await,
            Default::default(),
            "not due"
        );
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        let due = "UPDATE shop.curation_attestation \
                   SET negatives_at = timezone('UTC', now()) - interval '2 days', debt_checked_at = NULL";
        sqlx::query(due).execute(&pool).await.unwrap();
        assert_eq!(repair(&pool, &bad, &graph_url, 1000).await.disagreed, 1);
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        sqlx::query(due).execute(&pool).await.unwrap();
        let done = repair(&pool, &good, &graph_url, 1000).await;
        assert_eq!(done.confirmed, 1, "{done:?}");
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
        assert!(disagreements(&pool).await.is_empty());

        // So is a negative the subgraph's block contradicted.
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        let mut txs = fixture["transactions"].clone();
        txs[&later]["input"] = json!("0xa9059cbb");
        let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let negative_at = |hash: String| {
            let mut graph = graph_of(&fixture);
            graph
                .curations
                .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
            graph.hashes.insert(97_780_435, hash);
            graph
        };
        let (wrong, _) = graph_rpc(negative_at(format!("0x{:064x}", 1))).await;
        assert_eq!(repair(&pool, &rpc_url, &wrong, 1000).await.disagreed, 1);
        sqlx::query(due).execute(&pool).await.unwrap();
        let (right, _) = graph_rpc(negative_at(block_hash)).await;
        let done = repair(&pool, &rpc_url, &right, 1000).await;
        assert_eq!((done.negatives, done.disagreed), (1, 0), "{done:?}");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// The repair's budget bounds its database waits too. With its own state
    /// locked by another session, an attempt returns within its budget,
    /// holds no lock the walk needs meanwhile (a rewind takes the reads lock
    /// and raises the epoch while the repair waits), and leaves no statement
    /// waiting behind it. With the transactions table locked against
    /// writes, its blocked write gives the reads lock back by the deadline.
    #[tokio::test]
    async fn a_blocked_database_costs_the_repair_its_budget_only() {
        use std::time::Duration;
        let fixture = curation_fixture();
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        let waiting = || async {
            let mut left = 0;
            for _ in 0..50 {
                left = sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock'",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                if left == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            left
        };

        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_attestation IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let held = tokio::time::timeout(
            Duration::from_millis(650),
            repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                Duration::from_millis(100),
            ),
        )
        .await;
        assert_eq!(
            held.expect("a 100 ms repair held past 650 ms"),
            Default::default()
        );
        assert_eq!(waiting().await, 0, "the first repair still waits");
        // Observe the repair waiting on our table lock. A nonblocking
        // acquisition tests lock ownership independently of CI scheduling.
        let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *lock)
            .await
            .unwrap();
        let rewind = async {
            let mut tx = pool.begin().await.unwrap();
            tokio::time::timeout(Duration::from_secs(4), async {
                loop {
                    let blocked: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted
                         AND relation = 'shop.curation_attestation'::regclass
                         AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
                         AND $1 = ANY(pg_blocking_pids(pid)))",
                    )
                    .bind(holder)
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
                    if blocked {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("repair never waited on the curation attestation table lock");
            let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, $2)")
                .bind(READS_LOCK)
                .bind(137_i32)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert!(free, "the blocked repair held the rewind lock");
            sqlx::query(RAISE_EPOCH).execute(&mut *tx).await.unwrap();
            tx.commit().await.unwrap();
        };
        // The first attempt exercised the repair deadline. This attempt only
        // needs to stay blocked until the rewind commits. Drop it then and
        // release the table lock so PostgreSQL can drain the pending query.
        tokio::select! {
            done = repair_within(
                &pool, &rpc_url, &graph_url, 1000, usize::MAX, Duration::from_secs(10),
            ) => panic!("repair finished before the rewind committed: {done:?}"),
            result = tokio::time::timeout(Duration::from_secs(6), rewind) => {
                result.expect("rewind did not commit while the repair was blocked");
            }
        }
        lock.rollback().await.unwrap();
        assert_eq!(waiting().await, 0, "a repair statement still waits");

        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event_tx IN EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let done = tokio::time::timeout(
            Duration::from_millis(2000),
            repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                Duration::from_millis(800),
            ),
        )
        .await
        .expect("an 800 ms repair held past 2 s");
        assert_eq!(done.confirmed, 0, "{done:?}");
        let mut free = false;
        for _ in 0..25 {
            let mut tx = pool.begin().await.unwrap();
            free = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, $2)")
                .bind(READS_LOCK)
                .bind(137_i32)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            tx.rollback().await.unwrap();
            if free {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(free, "the blocked write still holds the reads lock");
        lock.rollback().await.unwrap();

        // With every connection of the pool taken, too.
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let taken = pool.acquire().await.unwrap();
        let held = tokio::time::timeout(
            Duration::from_millis(650),
            repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                Duration::from_millis(100),
            ),
        )
        .await;
        drop(taken);
        assert_eq!(
            held.expect("a 100 ms repair held past 650 ms by the pool"),
            Default::default()
        );
    }

    /// The repair's status is one snapshot, and while the collections walk
    /// has no cursor its debt is unknown (null), never zero.
    #[tokio::test]
    async fn the_repair_status_never_shows_an_unread_debt_as_none() {
        use super::super::curation_attestation::read_status as status;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        sqlx::query("DELETE FROM shop.collection_event_tx")
            .execute(&pool)
            .await
            .unwrap();
        let unread = status(&pool).await;
        for field in [
            "through",
            "rowless",
            "unresolved",
            "unknownCollections",
            "disagreed",
            "deferred",
        ] {
            assert_eq!(unread[field], Value::Null, "{field}: {unread}");
        }
        bind_collections_cursor(&pool, 137).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let read = status(&pool).await;
        assert_eq!(
            (
                read["through"].clone(),
                read["rowless"].clone(),
                read["disagreed"].clone()
            ),
            (json!(97_895_000), json!(3), json!(0)),
            "{read}"
        );
    }

    /// The candidates an attempt matches and the scan they are staged under
    /// come from one walk. Here the walk moves (an event's block time
    /// changed, the epoch raised, the checkpoint replaced) after the
    /// candidates are read and before the walk is: that attempt pins
    /// nothing, and the next scan, on the new walk, finds the subgraph's
    /// curation at the old time no match, so the event stays unknown.
    #[tokio::test]
    async fn candidates_and_pin_come_from_one_walk() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut graph = graph_of(&fixture);
        graph.at.1 = format!("0x{:064x}", 1234);
        let replaced = graph.at.1.clone();
        let (graph_url, served) = graph_rpc(graph).await;
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.chain_cursor IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *writer)
            .await
            .unwrap();
        let first = {
            let (pool, rpc_url, graph_url) = (pool.clone(), rpc_url.clone(), graph_url.clone());
            tokio::spawn(async move { repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await })
        };
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let waits: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks l \
                     WHERE l.relation = 'shop.chain_cursor'::regclass AND l.mode = 'AccessShareLock' \
                       AND NOT l.granted AND pg_backend_pid() = ANY (pg_blocking_pids(l.pid)))",
                )
                .fetch_one(&mut *writer)
                .await
                .unwrap();
                if waits {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the attempt reads the walk after its candidates");
        sqlx::query(
            "UPDATE shop.collection_event SET block_time = block_time + 1 \
             WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        sqlx::query(RAISE_EPOCH)
            .execute(&mut *writer)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE shop.chain_checkpoint SET block_hash = $1 \
             WHERE network = 'matic' AND indexer = 'collections'",
        )
        .bind(&replaced)
        .execute(&mut *writer)
        .await
        .unwrap();
        writer.commit().await.unwrap();
        let first = first.await.unwrap();
        assert_eq!(first, Default::default(), "pinned on another walk");
        assert_eq!(
            *served.calls.lock().unwrap(),
            0,
            "a subgraph read spent on a walk that is gone"
        );
        let resumed = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!(resumed.confirmed, 2, "{resumed:?}");
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
    }

    /// A negatives round asks about no more blocks than the round size, as
    /// the positives' rounds do: at one block a round, no request names two.
    #[tokio::test]
    async fn a_negatives_round_keeps_to_the_round_size() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let logs = curation_logs_of(&fixture);
        let (earlier, later) = (
            fixture_hash(&fixture, "0xeb17cbedea"),
            fixture_hash(&fixture, "0x3c860d157e"),
        );
        let mut txs = fixture["transactions"].clone();
        let mut graph = graph_of(&fixture);
        // Every owed event a negative, in two blocks.
        for hash in [&earlier, &later] {
            txs[hash]["input"] = json!("0xa9059cbb");
        }
        graph.curations.retain(|c| {
            let tx = c["txHash"].as_str().unwrap().to_ascii_lowercase();
            tx != earlier && tx != later
        });
        for block in [97_732_792, 97_780_435] {
            let hash = logs
                .iter()
                .find(|l| hex_field(l, "blockNumber") == Some(block))
                .unwrap()["blockHash"]
                .as_str()
                .unwrap()
                .to_string();
            graph.hashes.insert(block, hash);
        }
        let (rpc_url, chain) = curation_rpc(txs, logs).await;
        let (graph_url, _) = graph_rpc(graph).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 3);
        // The same negatives to settle again, one block a round.
        for statement in [
            "DELETE FROM shop.collection_event_tx WHERE block_number IN (97732792, 97780435)",
            "UPDATE shop.curation_attestation SET negatives_at = NULL, confirm_chunk = 1",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        chain.widest.store(0, Ordering::SeqCst);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 3);
        assert_eq!(
            chain.widest.load(Ordering::SeqCst),
            1,
            "a request named more blocks than its round"
        );
    }

    /// A staged attestation names the event it matched (its block time and
    /// approval): an event that no longer is that one is not confirmed on
    /// it, and stays unknown, with no disagreement, until a scan attests it.
    #[tokio::test]
    async fn a_changed_event_is_not_confirmed_on_an_old_attestation() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
            1
        );
        sqlx::query(
            "UPDATE shop.collection_event SET block_time = block_time + 1 \
             WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
        )
        .execute(&pool)
        .await
        .unwrap();
        let done = repair(&pool, &rpc_url, &graph_url, 1).await;
        assert_eq!((done.confirmed, done.disagreed), (2, 0), "{done:?}");
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
    }

    /// An endpoint that answers every request, slowly and without batches,
    /// still gets the confirmation done, of positives and of negatives: the
    /// network calls stop short of the deadline so what they read is saved,
    /// and a round that settled nothing is halved for the next attempt.
    #[tokio::test]
    async fn a_slow_healthy_endpoint_still_makes_progress() {
        let fixture = curation_fixture();
        let logs = curation_logs_of(&fixture);
        for case in ["positives", "negatives"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            let mut graph = graph_of(&fixture);
            if case == "negatives" {
                for prefix in ["0xeb17cbedea", "0x3c860d157e"] {
                    txs[&fixture_hash(&fixture, prefix)]["input"] = json!("0xa9059cbb");
                }
                graph
                    .curations
                    .retain(|c| !c["id"].as_str().unwrap().starts_with(CREATED));
                for block in [97_732_792, 97_780_435] {
                    let hash = logs
                        .iter()
                        .find(|l| hex_field(l, "blockNumber") == Some(block))
                        .unwrap()["blockHash"]
                        .as_str()
                        .unwrap()
                        .to_string();
                    graph.hashes.insert(block, hash);
                }
            }
            let (rpc_url, chain) = curation_rpc(txs, logs.clone()).await;
            let (graph_url, _) = graph_rpc(graph).await;
            let pages = graph_curations(&fixture)
                .iter()
                .filter(|c| case == "positives" || !c["id"].as_str().unwrap().starts_with(CREATED))
                .count();
            let staged = repair_pages(&pool, &rpc_url, &graph_url, 1, pages).await;
            assert_eq!((staged.pages, staged.confirmed), (pages, 0), "{case}");
            chain
                .batchless
                .store(true, std::sync::atomic::Ordering::SeqCst);
            chain
                .delay_ms
                .store(128, std::sync::atomic::Ordering::SeqCst);
            let mut passes = Vec::new();
            for _ in 0..5 {
                let done = repair_within(
                    &pool,
                    &rpc_url,
                    &graph_url,
                    1000,
                    usize::MAX,
                    std::time::Duration::from_millis(480),
                )
                .await;
                passes.push(done.confirmed + done.negatives);
            }
            assert_eq!(counts(&pool).await.rowless, 0, "{case}: passes {passes:?}");
        }
    }

    /// Only a well-formed transaction that calls no committee function
    /// proves a negative. A sender or an input that is not well-formed is
    /// evidence missing (deferred); a committee call whose curator the rule
    /// cannot read is a disagreement, whether the subgraph attests the event
    /// or not.
    #[tokio::test]
    async fn only_a_wellformed_noncommittee_call_proves_a_negative() {
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let block_hash = curation_logs_of(&fixture)
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for case in [
            "a malformed sender",
            "an input not hex",
            "an undecodable committee call",
            "an attested undecodable committee call",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            match case {
                "a malformed sender" => {
                    txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(96)));
                    txs[&later]["from"] = json!("0x12");
                }
                "an input not hex" => txs[&later]["input"] = json!("0xzz"),
                _ => txs[&later]["input"] = json!("0x0c53c51c00"),
            }
            let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            if case != "an attested undecodable committee call" {
                graph
                    .curations
                    .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
            }
            graph.hashes.insert(97_780_435, block_hash.clone());
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!((done.confirmed, done.negatives), (2, 0), "{case}: {done:?}");
            assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None, "{case}");
            let deferred: i64 =
                sqlx::query_scalar("SELECT count(*) FROM shop.curation_attestation_retry")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if case.contains("undecodable") {
                let reason = reasons(&pool).await.remove(0);
                assert!(reason.starts_with("malformed:"), "{case}: {reason}");
                assert_eq!(deferred, 0, "{case}");
            } else {
                assert!(disagreements(&pool).await.is_empty(), "{case}");
                assert_eq!(deferred, 1, "{case}");
            }
        }
    }

    /// A pin the subgraph no longer serves does not hold an unfinished scan
    /// forever: after three failed attempts in a row the scan is pinned
    /// again, at the newest checkpoint the subgraph serves, under a new scan
    /// id with nothing staged, and completes.
    #[tokio::test]
    async fn a_pin_the_subgraph_no_longer_serves_is_replaced() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (old, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair_pages(&pool, &rpc_url, &old, 1, 1).await.pages, 1);
        let mut graph = graph_of(&fixture);
        graph.at = (PIN.0 + 1, format!("0x{:064x}", 98));
        sqlx::query(
            "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
             VALUES ('collections', 'matic', $1, $2, 0)",
        )
        .bind(graph.at.0)
        .bind(&graph.at.1)
        .execute(&pool)
        .await
        .unwrap();
        let (new, _) = graph_rpc(graph).await;
        let mut confirmed = Vec::new();
        for _ in 0..4 {
            sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                .execute(&pool)
                .await
                .unwrap();
            confirmed.push(repair(&pool, &rpc_url, &new, 1000).await.confirmed);
        }
        assert_eq!(confirmed, [0, 0, 0, 3]);
        let (scan, block, failures): (i64, i64, i32) =
            sqlx::query_as("SELECT scan_id, block_number, failures FROM shop.curation_attestation")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((scan, block, failures), (2, PIN.0 + 1, 0));
    }

    /// A subgraph trailing the walk is pinned where it serves. After one
    /// refusal, its indexed block takes the search past every checkpoint it
    /// has not reached (five of them would use up an attempt's reads); one
    /// it does not serve at that hash (another branch) gives way to the next
    /// older covering checkpoint; and a search mark left under every
    /// covering checkpoint starts the search again from the newest.
    #[tokio::test]
    async fn a_trailing_subgraph_is_pinned_where_it_serves() {
        let fixture = curation_fixture();
        for case in [
            "one newer unindexed",
            "five newer unindexed",
            "a newer one on another branch",
            "a search mark below every checkpoint",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            let newer: Vec<(i64, String)> = match case {
                "one newer unindexed" => vec![(PIN.0 + 1, format!("0x{:064x}", 98))],
                "five newer unindexed" => (1..=5)
                    .map(|i| (PIN.0 + i, format!("0x{:064x}", 90 + i)))
                    .collect(),
                "a newer one on another branch" => {
                    // The subgraph has indexed past the pin, at another
                    // hash than the walk's checkpoint there.
                    graph.also.push(graph.at.clone());
                    graph.at = (PIN.0 + 1, format!("0x{:064x}", 77));
                    vec![(PIN.0 + 1, format!("0x{:064x}", 78))]
                }
                _ => {
                    // Left by an earlier search: nothing under it covers.
                    sqlx::query(
                        "INSERT INTO shop.curation_attestation (network, pin_below) VALUES ('matic', $1)",
                    )
                    .bind(PIN.0)
                    .execute(&pool)
                    .await
                    .unwrap();
                    Vec::new()
                }
            };
            for (number, hash) in &newer {
                sqlx::query(
                    "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
                     VALUES ('collections', 'matic', $1, $2, 0)",
                )
                .bind(number)
                .bind(hash)
                .execute(&pool)
                .await
                .unwrap();
            }
            let (graph_url, _) = graph_rpc(graph).await;
            let mut done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            if case == "a search mark below every checkpoint" {
                // That attempt starts the search again from the newest.
                assert_eq!(done, Default::default(), "{case}");
                sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                    .execute(&pool)
                    .await
                    .unwrap();
                done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            }
            assert_eq!(done.confirmed, 3, "{case}: {done:?}");
            let pinned: i64 =
                sqlx::query_scalar("SELECT block_number FROM shop.curation_attestation")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(pinned, PIN.0, "{case}");
        }
    }

    /// A negative whose three reads (the subgraph's block at its height, the
    /// log, the transaction) do not fit one attempt still settles: the
    /// height, once the subgraph proves it, is kept for the scan, so the
    /// next attempt asks only the RPC.
    #[tokio::test]
    async fn a_slow_negative_keeps_its_proven_height() {
        use std::{sync::atomic::Ordering, time::Duration};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let logs = curation_logs_of(&fixture);
        let mut graph = graph_of(&fixture);
        graph
            .curations
            .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
        let hash = logs
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        graph.hashes.insert(97_780_435, hash);
        let mut txs = fixture["transactions"].clone();
        txs[&fixture_hash(&fixture, "0x3c860d157e")]["input"] = json!("0xa9059cbb");
        let (rpc_url, chain) = curation_rpc(txs, logs).await;
        let (graph_url, graph) = graph_rpc(graph).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 1);
        // The negative to settle again, nothing of it kept, one block a
        // round, on a slow subgraph and a slow endpoint.
        for statement in [
            "DELETE FROM shop.collection_event_tx WHERE block_number = 97780435 AND log_index = 8",
            "DELETE FROM shop.curation_attestation_height",
            "UPDATE shop.curation_attestation SET negatives_at = NULL, confirm_chunk = 1",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        graph.numbered_delay.store(230, Ordering::SeqCst);
        chain.delay_ms.store(155, Ordering::SeqCst);
        let budget = Duration::from_millis(600);
        repair_within(&pool, &rpc_url, &graph_url, 1000, usize::MAX, budget).await;
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_attestation_height")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kept, 1, "the proven height is kept");
        for _ in 0..4 {
            sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                .execute(&pool)
                .await
                .unwrap();
            repair_within(&pool, &rpc_url, &graph_url, 1000, usize::MAX, budget).await;
        }
        assert_eq!(counts(&pool).await.rowless, 0);
    }

    /// A slow subgraph still gets pinned: the pin takes one subgraph read
    /// when the newest covering checkpoint is served; and when it is not,
    /// the search goes on in the next attempt under the refused one, so a
    /// subgraph trailing the walk by a checkpoint is pinned too. Either way
    /// the scan then completes.
    #[tokio::test]
    async fn a_slow_subgraph_is_still_pinned() {
        use std::{sync::atomic::Ordering, time::Duration};
        let fixture = curation_fixture();
        for case in ["serves the newest", "trails by one"] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            if case == "trails by one" {
                sqlx::query(
                    "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
                     VALUES ('collections', 'matic', $1, $2, 0)",
                )
                .bind(PIN.0 + 1)
                .bind(format!("0x{:064x}", 98))
                .execute(&pool)
                .await
                .unwrap();
            }
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let (graph_url, graph) = graph_rpc(graph_of(&fixture)).await;
            graph.read_delay.store(250, Ordering::SeqCst);
            for _ in 0..5 {
                sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                    .execute(&pool)
                    .await
                    .unwrap();
                repair_within(
                    &pool,
                    &rpc_url,
                    &graph_url,
                    1000,
                    usize::MAX,
                    Duration::from_millis(600),
                )
                .await;
            }
            let pinned: Option<i64> =
                sqlx::query_scalar("SELECT block_number FROM shop.curation_attestation")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(pinned, Some(PIN.0), "{case}");
            assert_eq!(counts(&pool).await.rowless, 0, "{case}");
        }
    }

    /// One request goes plain: an endpoint without batches, whose refusal of
    /// a batch takes as long as a request, settles a lone negative whose
    /// height is already kept, one block a round, in one attempt's window.
    /// Its replies take their time on a paused clock ([`on_replies`]).
    #[tokio::test]
    async fn a_single_request_goes_plain() {
        use std::{sync::atomic::Ordering, time::Duration};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let logs = curation_logs_of(&fixture);
        let mut graph = graph_of(&fixture);
        graph
            .curations
            .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
        let hash = logs
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        graph.hashes.insert(97_780_435, hash);
        let mut txs = fixture["transactions"].clone();
        txs[&fixture_hash(&fixture, "0x3c860d157e")]["input"] = json!("0xa9059cbb");
        let (rpc_url, chain) = curation_rpc(txs, logs).await;
        let (graph_url, _) = graph_rpc(graph).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 1);
        for statement in [
            "DELETE FROM shop.collection_event_tx WHERE block_number = 97780435 AND log_index = 8",
            "UPDATE shop.curation_attestation SET negatives_at = NULL, confirm_chunk = 1",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        chain.batchless.store(true, Ordering::SeqCst);
        chain.refusal_delay.store(135, Ordering::SeqCst);
        chain.delay_ms.store(135, Ordering::SeqCst);
        chain.sends.store(0, Ordering::SeqCst);
        let done = on_replies(
            &[&chain.due],
            repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                Duration::from_millis(600),
            ),
        )
        .await;
        assert_eq!(done.negatives, 1, "{done:?}");
        assert_eq!(counts(&pool).await.rowless, 0);
        assert_eq!(
            chain.sends.load(Ordering::SeqCst),
            2,
            "the log and the transaction, one plain request each"
        );
    }

    /// Every phase finishes with one network call an attempt. Each call (a
    /// subgraph read, an RPC request, a refused batch) takes 170 ms on a
    /// paused clock ([`on_replies`]), 30 ms under its cap (half the budget),
    /// so an attempt's 320 ms window fits exactly one, and none backs the
    /// repair off. The
    /// pin, the pages, the positives' logs and transactions, and the
    /// negative's height, log and transaction then each complete within a
    /// bounded number of attempts, because each kept what its call read. On
    /// an endpoint with batches, on one without (singletons plain), and
    /// with rounds across blocks on one without (a refused batch, then the
    /// round halved).
    #[tokio::test]
    async fn every_phase_finishes_with_one_call_an_attempt() {
        use std::{sync::atomic::Ordering, time::Duration};
        let budget = Duration::from_millis(400);
        let latency = 170;
        let bound = 14;
        let fixture = curation_fixture();
        let logs = curation_logs_of(&fixture);
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let block_hash = logs
            .iter()
            .find(|l| hex_field(l, "blockNumber") == Some(97_780_435))
            .unwrap()["blockHash"]
            .as_str()
            .unwrap()
            .to_string();
        for (endpoint, events) in [
            ("batches", "positives and a negative"),
            ("no batches", "positives and a negative"),
            ("no batches", "positives in two blocks"),
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            let mut graph = graph_of(&fixture);
            if events == "positives and a negative" {
                txs[&later]["input"] = json!("0xa9059cbb");
                graph
                    .curations
                    .retain(|c| !c["id"].as_str().unwrap().ends_with("-8"));
                graph.hashes.insert(97_780_435, block_hash.clone());
            }
            let (rpc_url, chain) = curation_rpc(txs, logs.clone()).await;
            let (graph_url, graph) = graph_rpc(graph).await;
            graph.read_delay.store(latency, Ordering::SeqCst);
            chain.delay_ms.store(latency, Ordering::SeqCst);
            if endpoint == "no batches" {
                chain.batchless.store(true, Ordering::SeqCst);
                chain.refusal_delay.store(latency, Ordering::SeqCst);
            }
            let mut attempts = 0;
            while counts(&pool).await.rowless > 0 {
                attempts += 1;
                assert!(
                    attempts <= bound,
                    "{endpoint}, {events}: unfinished after {bound} attempts"
                );
                on_replies(
                    &[&chain.due, &graph.due],
                    repair_within(&pool, &rpc_url, &graph_url, 1000, usize::MAX, budget),
                )
                .await;
            }
            let disputes: i64 =
                sqlx::query_scalar("SELECT count(*) FROM shop.curation_disagreement")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(disputes, 0, "{endpoint}, {events}");
            // At most one completed and one cut request an attempt.
            let sends = *graph.calls.lock().unwrap() + chain.sends.load(Ordering::SeqCst);
            assert!(
                sends <= 2 * attempts,
                "{endpoint}, {events}: {sends} requests in {attempts} attempts"
            );
        }
    }

    /// A kept position that no longer holds its transaction (none there now,
    /// or another one) is forgotten, with no disagreement: the event is
    /// deferred, and once due its log is read again and it is confirmed. A
    /// new pin starts with no kept evidence.
    #[tokio::test]
    async fn a_kept_position_that_moved_is_read_again() {
        let fixture = curation_fixture();
        let earlier = fixture_hash(&fixture, "0xeb17cbedea");
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        keep_evidence(&pool, 97_732_792, 9, &earlier, 7).await;
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed,
            3,
            "evidence from before the pin used"
        );

        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 5).await.pages,
            5
        );
        keep_evidence(&pool, 97_732_792, 9, &earlier, 7).await;
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!(done.confirmed, 2, "{done:?}");
        let (kept, deferred): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM shop.curation_attestation_log), \
                    (SELECT count(*) FROM shop.curation_attestation_retry \
                     WHERE block_number = 97732792 AND log_index = 9)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((kept, deferred), (0, 1));
        assert!(disagreements(&pool).await.is_empty());
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        assert_eq!(counts(&pool).await.rowless, 0);

        // Another transaction at the kept position now: forgotten as well,
        // with no disagreement, and read again once due.
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 5).await.pages,
            5
        );
        for log_index in [9, 10] {
            keep_evidence(&pool, 97_732_792, log_index, &earlier, 3).await;
        }
        chain
            .impostors
            .lock()
            .unwrap()
            .insert(earlier.clone(), format!("0x{:064x}", 5));
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_attestation_log")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(kept, 0);
        assert!(disagreements(&pool).await.is_empty());
        chain.impostors.lock().unwrap().clear();
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 2);
    }

    /// A scan whose deployment the subgraph no longer answers from (a
    /// redeployment) fails its pages, and after three failed attempts is
    /// pinned again under the new deployment, revalidated, and completes.
    #[tokio::test]
    async fn a_changed_deployment_is_pinned_again() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (old, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair_pages(&pool, &rpc_url, &old, 1, 1).await.pages, 1);
        let mut graph = graph_of(&fixture);
        graph.deployment = "QmRedeployed".into();
        let (new, _) = graph_rpc(graph).await;
        let mut confirmed = Vec::new();
        for _ in 0..4 {
            sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
                .execute(&pool)
                .await
                .unwrap();
            confirmed.push(repair(&pool, &rpc_url, &new, 1000).await.confirmed);
        }
        assert_eq!(confirmed, [0, 0, 0, 3]);
        let (scan, deployment): (i64, String) =
            sqlx::query_as("SELECT scan_id, deployment FROM shop.curation_attestation")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!((scan, deployment.as_str()), (2, "QmRedeployed"));
    }

    /// The RPC transport, counted in HTTP requests: a full batch is one
    /// request per round of logs and one per round of transactions; a batch
    /// answered in part keeps what it answered and sends only the rest, one
    /// plain request each.
    #[tokio::test]
    async fn a_partly_answered_batch_resends_only_the_rest() {
        use std::sync::atomic::Ordering;
        let fixture = curation_fixture();
        for (case, sends) in [("full", 2), ("in part", 4)] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            if case == "in part" {
                chain.batch_answers.store(1, Ordering::SeqCst);
            }
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(done.confirmed, 3, "{case}: {done:?}");
            assert_eq!(chain.sends.load(Ordering::SeqCst), sends, "{case}");
        }
    }

    /// A rewind takes the transactions with their events.
    #[tokio::test]
    async fn a_rewind_drops_the_transactions_past_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            ChainNet::Matic,
            &curation_rows(&curation_fixture()),
        )
        .await
        .unwrap();
        CollectionsIndex::default()
            .rewind(&mut conn, 97_732_800)
            .await
            .unwrap();
        let left: Vec<i64> =
            sqlx::query_scalar("SELECT block_number FROM shop.collection_event_tx ORDER BY 1")
                .fetch_all(&mut *conn)
                .await
                .unwrap();
        assert_eq!(left, [97_163_148, 97_732_792, 97_732_792]);
    }

    /// The subgraph's rules around the rescue start, on synthetic events of
    /// one collection: a `SetApproved` before it is a curation, approved or
    /// rejected; one after it is not. A `RescueItem` at the start block always
    /// is; past it, only one that changes the item's content, of an item
    /// that exists. A transaction that calls no committee function is no
    /// curation. Within one block time, the id decides, byte by byte. Two
    /// rescues of an item never added make none: a rescue creates no item.
    /// An event that can be no curation never holds the read, row or not,
    /// and another collection's unknown curation never holds this one's.
    #[tokio::test]
    async fn the_rules_follow_the_subgraph_around_the_rescue_start() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let start = curations::rescue_start(137);
        let c = "0x00000000000000000000000000000000000000c0";
        let d = "0x00000000000000000000000000000000000000d0";
        let tx = |n: u8| format!("0x{:064x}", n);
        let ev = |block: i64, log: i32, kind: &'static str, n: u8| CollectionEvent {
            block_number: block,
            log_index: log,
            block_time: block,
            kind,
            contract_address: c.into(),
            tx_hash: Some(tx(n)),
            ..Default::default()
        };
        let item = |block: i64, log: i32, kind: &'static str, item: &str, hash: &str, n: u8| {
            CollectionEvent {
                item_id: Some(item.into()),
                content_hash: Some(hash.into()),
                ..ev(block, log, kind, n)
            }
        };
        let approved = |block: i64, log: i32, flag: bool, n: u8| CollectionEvent {
            flag: Some(flag),
            ..ev(block, log, KIND_SET_APPROVED, n)
        };
        let rows = vec![
            item(start - 10, 0, KIND_ADD_ITEM, "0", "a", 1),
            approved(start - 9, 0, true, 2),
            approved(start - 8, 0, false, 3),
            item(start - 7, 0, KIND_RESCUE_ITEM, "0", "b", 4),
            item(start, 0, KIND_RESCUE_ITEM, "0", "b", 5),
            approved(start + 1, 0, true, 6),
            item(start + 2, 0, KIND_RESCUE_ITEM, "0", "b", 7),
            item(start + 3, 0, KIND_RESCUE_ITEM, "0", "c", 8),
            item(start + 4, 0, KIND_RESCUE_ITEM, "1", "x", 9),
            item(start + 5, 0, KIND_RESCUE_ITEM, "0", "d", 10),
            item(start + 6, 9, KIND_RESCUE_ITEM, "0", "e", 11),
            item(start + 6, 10, KIND_RESCUE_ITEM, "0", "f", 11),
            item(start + 7, 0, KIND_RESCUE_ITEM, "2", "x", 12),
            item(start + 8, 0, KIND_RESCUE_ITEM, "2", "y", 13),
            // Another collection's curation, whose transaction no read
            // answers: it stays unknown.
            CollectionEvent {
                contract_address: d.into(),
                ..approved(start - 5, 0, true, 14)
            },
        ];
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &rows)
            .await
            .unwrap();
        drop(conn);
        let committee = format!("0x81c9308e{}", "00".repeat(32));
        let sender = |n: u8| format!("0x{:040x}", u32::from(n) + 0xc000);
        let mut txs = serde_json::Map::new();
        for n in 1..=13u8 {
            let input = if n == 10 {
                "0xa9059cbb".to_string()
            } else {
                committee.clone()
            };
            txs.insert(tx(n), json!({ "from": sender(n), "input": input }));
        }
        let (url, _) = curation_rpc(Value::Object(txs), logs_of(&rows)).await;
        let http = crate::http::Outbound::for_tests();
        resolve_curators(&pool, &Rpc::at(&http, &url))
            .await
            .unwrap();
        let curation = |block: i64, log: i32, n: u8, approved: bool| curations::Curation {
            id: format!("{c}-{}-{log}", tx(n)),
            collection: c.into(),
            curator: sender(n),
            is_approved: approved,
            timestamp: block,
        };
        for (through, newest) in [
            (start - 10, None),
            (start - 9, Some(curation(start - 9, 0, 2, true))),
            (start - 8, Some(curation(start - 8, 0, 3, false))),
            (start - 7, Some(curation(start - 8, 0, 3, false))),
            (start, Some(curation(start, 0, 5, true))),
            (start + 1, Some(curation(start, 0, 5, true))),
            (start + 2, Some(curation(start, 0, 5, true))),
            (start + 3, Some(curation(start + 3, 0, 8, true))),
            (start + 4, Some(curation(start + 3, 0, 8, true))),
            (start + 5, Some(curation(start + 3, 0, 8, true))),
            (start + 6, Some(curation(start + 6, 9, 11, true))),
            (start + 7, Some(curation(start + 6, 9, 11, true))),
            (start + 8, Some(curation(start + 6, 9, 11, true))),
        ] {
            assert_eq!(
                latest_at(&pool, c, through).await,
                Some(newest),
                "through {through}"
            );
        }
        // A post-start `SetApproved` and a pre-start rescue, without rows.
        sqlx::query("DELETE FROM shop.collection_event_tx WHERE block_number = ANY($1)")
            .bind(vec![start + 1, start - 7])
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            latest_at(&pool, c, start + 2).await,
            Some(Some(curation(start, 0, 5, true)))
        );
        // Asked together, each collection is answered on its own.
        let mut conn = pool.acquire().await.unwrap();
        let both = curations::latest_curations(&mut conn, 137, &[c.into(), d.into()], start + 8)
            .await
            .unwrap();
        assert_eq!(
            both[c],
            curations::Newest::Curated(curation(start + 6, 9, 11, true))
        );
        assert_eq!(both[d], curations::Newest::Unknown);
    }

    /// Kept log evidence written as a confirmation writes it: the
    /// transaction (hash, index) at the stored event's position, for the
    /// checked identity of that event as stored now.
    async fn keep_evidence(
        pool: &PgPool,
        block: i64,
        log_index: i32,
        tx_hash: &str,
        tx_index: i32,
    ) {
        use sqlx::Row;
        let row = sqlx::query(
            "SELECT contract_address, block_time, kind, item_id::text AS item_id, flag, content_hash, metadata \
             FROM shop.collection_event WHERE network = 'matic' AND block_number = $1 AND log_index = $2",
        )
        .bind(block)
        .bind(log_index)
        .fetch_one(pool)
        .await
        .unwrap();
        let candidate = crate::chain_index::curations::Candidate {
            block_number: block,
            log_index,
            collection: row.get("contract_address"),
            block_time: row.get("block_time"),
            kind: row.get("kind"),
            item_id: row.get("item_id"),
            flag: row.get("flag"),
            content_hash: row.get("content_hash"),
            metadata: row.get("metadata"),
        };
        sqlx::query(
            "INSERT INTO shop.curation_attestation_log (network, block_number, log_index, tx_hash, tx_index, event_digest) \
             VALUES ('matic', $1, $2, $3, $4, $5)",
        )
        .bind(block)
        .bind(log_index)
        .bind(tx_hash)
        .bind(tx_index)
        .bind(super::super::curation_attestation::checked_identity(&candidate))
        .execute(pool)
        .await
        .unwrap();
    }

    /// A scan pinned again after three failed attempts keeps that pin while
    /// its pages are read, even when every attempt is cut by its budget
    /// (170 ms subgraph reads in a 320 ms window, one page an attempt, on a
    /// paused clock: [`on_replies`]): the
    /// new pin starts from no failures, so it is not pinned again on the
    /// next attempt, and the scan completes under one scan id.
    #[tokio::test]
    async fn a_new_pin_keeps_its_scan_while_its_pages_are_read() {
        use std::{sync::atomic::Ordering, time::Duration};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (old, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair_pages(&pool, &rpc_url, &old, 1, 1).await.pages, 1);
        let mut graph = graph_of(&fixture);
        graph.at = (PIN.0 + 1, format!("0x{:064x}", 98));
        sqlx::query(
            "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
             VALUES ('collections', 'matic', $1, $2, 0)",
        )
        .bind(graph.at.0)
        .bind(&graph.at.1)
        .execute(&pool)
        .await
        .unwrap();
        let (new, served) = graph_rpc(graph).await;
        served.read_delay.store(170, Ordering::SeqCst);
        sqlx::query("UPDATE shop.curation_attestation SET failures = 3, retry_after = NULL")
            .execute(&pool)
            .await
            .unwrap();
        let (mut attempts, mut confirmed) = (0, 0);
        while confirmed < 3 {
            attempts += 1;
            assert!(attempts <= 14, "unfinished after 14 attempts");
            confirmed += on_replies(
                &[&served.due],
                repair_within(
                    &pool,
                    &rpc_url,
                    &new,
                    1,
                    usize::MAX,
                    Duration::from_millis(400),
                ),
            )
            .await
            .confirmed;
        }
        let scan: i64 = sqlx::query_scalar("SELECT scan_id FROM shop.curation_attestation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(scan, 2, "pinned again while its pages were read");
    }

    /// The status counts an event once: disputed by one scan and deferred by
    /// the next, which reads it again and fails to read its transaction, it
    /// is disputed, not deferred, until that scan settles it.
    #[tokio::test]
    async fn an_event_disputed_and_deferred_counts_once() {
        use super::super::curation_attestation::read_status;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut txs = fixture["transactions"].clone();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
        txs[&later]["from"] = json!(OLDER);
        let (rpc_url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.disagreed, 1);
        // The next scan reads it again, and its transaction read fails.
        sqlx::query(
            "UPDATE shop.curation_attestation \
             SET negatives_at = timezone('UTC', now()) - interval '2 days', debt_checked_at = NULL",
        )
        .execute(&pool)
        .await
        .unwrap();
        chain.tx_errors.lock().unwrap().insert(97_780_435);
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        let (scan, retries): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT scan_id FROM shop.curation_attestation), \
                    (SELECT count(*) FROM shop.curation_attestation_retry WHERE block_number = 97780435)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((scan, retries), (2, 1), "deferred by the next scan");
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
        let status = read_status(&pool).await;
        assert_eq!(
            (status["disagreed"].clone(), status["deferred"].clone()),
            (json!(1), json!(0)),
            "{status}"
        );
    }

    /// `/v1/indexes` serves the gate's summary of the curation repair: one
    /// row, counted on one snapshot, with when (`computedAt`) and its age, so
    /// it answers at once with the history's tables locked. The gate rewrites
    /// it at most every thirty seconds.
    #[tokio::test]
    async fn the_status_is_served_from_the_gates_summary() {
        use super::super::curation_attestation::{refresh_status, status};
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(refresh_status(&pool).await.unwrap(), "written");
        assert!(
            !refresh_status(&pool).await.unwrap(),
            "not again within the half minute"
        );
        sqlx::query(RAISE_EPOCH).execute(&pool).await.unwrap();
        assert!(
            refresh_status(&pool).await.unwrap(),
            "rewritten at once once counted on another walk"
        );
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let started = Instant::now();
        let served = status(&pool).await;
        let took = started.elapsed();
        lock.rollback().await.unwrap();
        assert!(took < Duration::from_millis(500), "{took:?}");
        assert_eq!(
            (
                served["rowless"].clone(),
                served["through"].clone(),
                served["stale"].clone()
            ),
            (json!(3), json!(97_895_000), json!(false)),
            "{served}"
        );
        assert!(served["computedAt"].is_string(), "{served}");
        assert!(
            served["ageSeconds"]
                .as_i64()
                .is_some_and(|age| (0..5).contains(&age)),
            "{served}"
        );
    }

    /// A summary older than five minutes, or counted on another walk (here a
    /// rewind's raised epoch), is served as every count unknown, with its
    /// time and age and `stale` set; a node with no summary reads the history
    /// itself.
    #[tokio::test]
    async fn a_stale_or_foreign_summary_reads_as_unknown() {
        use super::super::curation_attestation::{refresh_status, status};
        let fixture = curation_fixture();
        for case in [
            "older than five minutes",
            "a fraction of a second past five minutes",
            "counted on another walk",
            "no summary",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            sqlx::query(
                "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
            )
            .execute(&pool)
            .await
            .unwrap();
            match case {
                "older than five minutes" => {
                    assert!(refresh_status(&pool).await.unwrap());
                    sqlx::query(
                        "UPDATE shop.curation_status SET computed_at = computed_at - interval '6 minutes'",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
                "a fraction of a second past five minutes" => {
                    assert!(refresh_status(&pool).await.unwrap());
                    sqlx::query(
                        "UPDATE shop.curation_status \
                         SET computed_at = timezone('UTC', now()) - interval '300.001 seconds'",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
                "counted on another walk" => {
                    assert!(refresh_status(&pool).await.unwrap());
                    sqlx::query(RAISE_EPOCH).execute(&pool).await.unwrap();
                }
                _ => {}
            }
            let served = status(&pool).await;
            if case == "no summary" {
                assert_eq!(served["rowless"], json!(3), "{case}: read live: {served}");
                assert_eq!(
                    (served["computedAt"].clone(), served["stale"].clone()),
                    (Value::Null, json!(false)),
                    "{case}: read live, current, with no summary's time: {served}"
                );
            } else {
                assert_eq!(
                    (served["rowless"].clone(), served["stale"].clone()),
                    (Value::Null, json!(true)),
                    "{case}: {served}"
                );
                assert!(served["computedAt"].is_string(), "{case}: {served}");
                if case == "a fraction of a second past five minutes" {
                    assert!(
                        served["ageSeconds"]
                            .as_i64()
                            .is_some_and(|age| (300..302).contains(&age)),
                        "{case}: whole seconds served: {served}"
                    );
                }
            }
        }
    }

    /// The summary's own read is bounded and never falls back to the
    /// history: with its table locked, or with no connection to be had (the
    /// pool's only one held), the status answers every count unknown in about
    /// two seconds; with the summary unreadable (here, its table gone) it
    /// answers unknown at once rather than counting the history on the
    /// public route.
    #[tokio::test]
    async fn a_summary_that_cannot_be_read_answers_unknown() {
        use super::super::curation_attestation::{refresh_status, status};
        use std::time::{Duration, Instant};
        let fixture = curation_fixture();
        for case in ["locked", "no connection", "unreadable"] {
            let connections = if case == "no connection" { 1 } else { 3 };
            let Some(pool) = crate::db::scratch::isolated_pool(connections).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            sqlx::query(
                "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
            )
            .execute(&pool)
            .await
            .unwrap();
            assert!(refresh_status(&pool).await.unwrap());
            let mut lock = pool.begin().await.unwrap();
            match case {
                "locked" => {
                    sqlx::query("LOCK TABLE shop.curation_status IN ACCESS EXCLUSIVE MODE")
                        .execute(&mut *lock)
                        .await
                        .unwrap();
                }
                // The held transaction is the pool's only connection.
                "no connection" => {}
                "unreadable" => {
                    sqlx::query("DROP TABLE shop.curation_status")
                        .execute(&pool)
                        .await
                        .unwrap();
                }
                other => unreachable!("no case {other}"),
            }
            let started = Instant::now();
            let served = status(&pool).await;
            let took = started.elapsed();
            lock.rollback().await.unwrap();
            assert!(took < Duration::from_secs(4), "{case}: {took:?}");
            assert_eq!(served["rowless"], Value::Null, "{case}: {served}");
            assert_eq!(
                (served["computedAt"].clone(), served["stale"].clone()),
                (Value::Null, json!(true)),
                "{case}: {served}"
            );
        }
    }

    /// A call that runs out of time leaves no connection waiting in
    /// PostgreSQL behind it: the status's read of the history (on a node with
    /// no summary yet) and the gate's refresh each give up at their deadline
    /// with the events table still locked, and the pool's only connection is
    /// free at once. The summary table is held first (1.4 s, 5 s), so the
    /// blocked statement starts with part of the time already spent.
    #[tokio::test]
    async fn a_call_out_of_time_leaves_no_connection_waiting() {
        use super::super::curation_attestation::{refresh_status, status};
        use std::time::{Duration, Instant};
        let fixture = curation_fixture();
        for (case, held_first, within) in [
            (
                "status read live",
                Duration::from_millis(1400),
                Duration::from_millis(3000),
            ),
            ("refresh", Duration::from_secs(5), Duration::from_secs(12)),
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            sqlx::query(
                "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
            )
            .execute(&pool)
            .await
            .unwrap();
            let other = sqlx::postgres::PgPoolOptions::new()
                .max_connections(2)
                .connect_with(pool.connect_options().as_ref().clone())
                .await
                .unwrap();
            let mut summary = other.begin().await.unwrap();
            sqlx::query("LOCK TABLE shop.curation_status IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *summary)
                .await
                .unwrap();
            let mut events = other.begin().await.unwrap();
            sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *events)
                .await
                .unwrap();
            let started = Instant::now();
            let release = async move {
                tokio::time::sleep(held_first).await;
                summary.rollback().await.unwrap();
            };
            let call = async {
                match case {
                    "status read live" => {
                        assert_eq!(status(&pool).await["rowless"], Value::Null, "{case}");
                    }
                    "refresh" => {
                        assert!(refresh_status(&pool).await.is_err(), "{case}");
                    }
                    other => unreachable!("no case {other}"),
                }
            };
            tokio::join!(release, call);
            let took = started.elapsed();
            let next = tokio::time::timeout(
                Duration::from_millis(1200),
                sqlx::query("SELECT 1").execute(&pool),
            )
            .await;
            events.rollback().await.unwrap();
            assert!(took < within, "{case}: {took:?}");
            assert!(
                matches!(next, Ok(Ok(_))),
                "{case}: the connection still waits in PostgreSQL: {next:?}"
            );
        }
    }

    /// A call that reaches the read in flight after a later call took it
    /// still answers by its own deadline. Here the first call waits for a
    /// connection (its pool's only one held, until 1.8 s) while a second,
    /// started at 1.5 s through another pool to the same database, takes the
    /// status slot and reads the history with the events table locked, until
    /// its own deadline at 3.5 s. The first answers at its own, 2 s.
    #[tokio::test]
    async fn a_call_waiting_on_a_read_in_flight_answers_by_its_own_deadline() {
        use super::super::curation_attestation::status;
        use std::time::{Duration, Instant};
        let Some(first) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        pre_upgrade(&first, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&first)
        .await
        .unwrap();
        let second = sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_with(first.connect_options().as_ref().clone())
            .await
            .unwrap();
        let mut events = second.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *events)
            .await
            .unwrap();
        let held = first.acquire().await.unwrap();
        let started = Instant::now();
        let early = async {
            let served = status(&first).await;
            (served, started.elapsed())
        };
        let late = async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let late = tokio::spawn({
                let second = second.clone();
                async move { status(&second).await }
            });
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(held);
            late.await.unwrap()
        };
        let ((served, took), late) = tokio::join!(early, late);
        events.rollback().await.unwrap();
        assert_eq!(late["rowless"], Value::Null, "{late}");
        assert_eq!(served["rowless"], Value::Null, "{served}");
        assert!(took < Duration::from_millis(3000), "{took:?}");
    }

    /// The gate's refresh gives up at its deadline even when its pool would
    /// wait longer for a connection (here thirty seconds, its only one held).
    #[tokio::test]
    async fn a_refresh_waiting_for_a_connection_gives_up_at_its_deadline() {
        use super::super::curation_attestation::refresh_status;
        use std::time::{Duration, Instant};
        let Some(setup) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        pre_upgrade(&setup, &curation_fixture()).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(30))
            .connect_with(setup.connect_options().as_ref().clone())
            .await
            .unwrap();
        let held = pool.acquire().await.unwrap();
        let started = Instant::now();
        let refreshed = refresh_status(&pool).await;
        let took = started.elapsed();
        drop(held);
        assert!(refreshed.is_err(), "{refreshed:?}");
        assert!(took < Duration::from_secs(12), "{took:?}");
    }

    /// A process that runs the Polygon mainnet collections index spawns the
    /// status summary's own job with its index jobs, and one with the
    /// collections index off doesn't; an API process never does.
    #[tokio::test]
    async fn the_summary_job_is_spawned_with_the_collections_index() {
        use super::super::chain_walk::IndexSettings;
        use super::super::{MarketSettings, MarketplaceState, Settings};
        use std::sync::Arc;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let state = |collections_enabled: bool| {
            let market = MarketSettings::default().with_indexes(IndexSettings {
                collections_enabled,
                ..IndexSettings::default()
            });
            Arc::new(MarketplaceState::new(
                pool.clone(),
                crate::http::Outbound::for_tests(),
                Settings::for_tests().with_market(market),
            ))
        };
        let names = |jobs: &crate::jobs::Jobs| -> Vec<String> {
            jobs.report().into_iter().map(|j| j.name).collect()
        };
        for (collections_enabled, expected) in [(true, true), (false, false)] {
            let worker = crate::jobs::Jobs::new().with_fleet_jobs(false);
            state(collections_enabled).spawn_index_jobs(&worker, None);
            assert_eq!(
                names(&worker)
                    .iter()
                    .any(|n| n == "curation-status-summary"),
                expected,
                "collections index {collections_enabled}: {:?}",
                names(&worker)
            );
            worker.shutdown(std::time::Duration::from_secs(5)).await;
        }
        let api = crate::jobs::Jobs::new().with_fleet_jobs(false);
        state(true).spawn_api_jobs(&api);
        assert!(
            !names(&api).iter().any(|n| n == "curation-status-summary"),
            "{:?}",
            names(&api)
        );
        api.shutdown(std::time::Duration::from_secs(5)).await;
    }

    /// The status summary's own job runs on through a failed refresh: with
    /// its table gone a pass fails (the job keeps the error and goes on), and
    /// once the table is back the next pass writes the summary.
    #[tokio::test]
    async fn the_summary_job_runs_on_after_a_failed_refresh() {
        use super::super::curation_attestation::spawn_summary_every;
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("ALTER TABLE shop.curation_status RENAME TO curation_status_away")
            .execute(&pool)
            .await
            .unwrap();
        let jobs = crate::jobs::Jobs::new();
        let job = spawn_summary_every(&jobs, pool.clone(), Duration::from_millis(100));
        let report = || {
            jobs.report()
                .into_iter()
                .find(|j| j.name == "curation-status-summary")
                .expect("the summary's job")
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while report().last_error.is_none() {
            assert!(Instant::now() < deadline, "no pass failed");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let failed = report();
        assert!(
            failed
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("curation_status")),
            "{:?}",
            failed.last_error
        );
        sqlx::query("ALTER TABLE shop.curation_status_away RENAME TO curation_status")
            .execute(&pool)
            .await
            .unwrap();
        loop {
            let written: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_status")
                .fetch_one(&pool)
                .await
                .unwrap();
            if written == 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "no pass wrote the summary after the failure"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            matches!(report().state, crate::jobs::JobState::Running),
            "the job ran on"
        );
        job.cancel();
        jobs.shutdown(Duration::from_secs(5)).await;
    }

    /// Two workers refreshing the summary at once: the one whose write meets
    /// the other's committed row stands aside (no error), and the row is the
    /// other's.
    #[tokio::test]
    async fn a_refresh_racing_another_stands_aside() {
        use super::super::curation_attestation::refresh_status;
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut other = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO shop.curation_status (network, walk_owner, walk_epoch, computed_at, rowless) \
             VALUES ('matic', 0, 0, timezone('UTC', now()) - interval '1 minute', 42)",
        )
        .execute(&mut *other)
        .await
        .unwrap();
        let racing = tokio::spawn({
            let pool = pool.clone();
            async move { refresh_status(&pool).await }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                                WHERE datname = current_database() AND wait_event_type = 'Lock')",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            if waiting {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the refresh never met the other's row"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        other.commit().await.unwrap();
        assert!(
            !racing.await.unwrap().unwrap(),
            "the other worker's refresh stands"
        );
        let rowless: Option<i64> =
            sqlx::query_scalar("SELECT rowless FROM shop.curation_status WHERE network = 'matic'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rowless, Some(42));
    }

    /// `/v1/indexes` reads the repair's status at most once every thirty
    /// seconds (the calls in between get that read), and a read that can't
    /// finish within two seconds (here, the events table locked) answers
    /// null counts in about that time, not after the pool's timeout.
    #[tokio::test]
    async fn the_repair_status_is_shared_and_bounded() {
        use super::super::curation_attestation::{read_status, status};
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(status(&pool).await["rowless"], json!(3));
        sqlx::query(
            "INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved) \
             VALUES ('matic', 97780435, 8, $1, 3, false)",
        )
        .bind(fixture_hash(&fixture, "0x3c860d157e"))
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            status(&pool).await["rowless"],
            json!(3),
            "read again within the window"
        );
        assert_eq!(read_status(&pool).await["rowless"], json!(2));
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let started = Instant::now();
        let blocked = read_status(&pool).await;
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(blocked["rowless"], Value::Null);
        lock.rollback().await.unwrap();
    }

    /// An attempt with nothing to do reads no candidate: within a minute of
    /// an attempt that found nothing to do (nothing owed, or a finished scan
    /// with only a dispute left), it answers at once with the events table
    /// locked against it. A minute later on a moved walk, or with the
    /// negatives unchecked, it reads the candidates again, and so waits on
    /// the lock until its budget ends.
    #[tokio::test]
    async fn an_attempt_with_nothing_to_do_reads_no_candidate() {
        use std::time::{Duration, Instant};
        let fixture = curation_fixture();
        for (case, idle) in [
            ("nothing owed", true),
            ("a dispute left", true),
            ("the walk moved", false),
            ("negatives unchecked", false),
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            if matches!(case, "a dispute left" | "negatives unchecked") {
                let later = fixture_hash(&fixture, "0x3c860d157e");
                txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
                txs[&later]["from"] = json!(format!("0x{:040x}", 0xbad));
            }
            let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(
                done.confirmed,
                if matches!(case, "a dispute left" | "negatives unchecked") {
                    2
                } else {
                    3
                },
                "{case}: {done:?}"
            );
            // The attempt that finds nothing owed records it.
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            match case {
                "the walk moved" => {
                    // A minute past the last debt check, on another walk.
                    for statement in [
                        RAISE_EPOCH,
                        "UPDATE shop.curation_attestation \
                         SET debt_checked_at = debt_checked_at - interval '61 seconds'",
                    ] {
                        sqlx::query(statement).execute(&pool).await.unwrap();
                    }
                }
                "negatives unchecked" => {
                    sqlx::query(
                        "UPDATE shop.curation_attestation SET negatives_at = NULL, \
                         debt_checked_at = debt_checked_at - interval '61 seconds'",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
                _ => {}
            }
            let mut lock = pool.begin().await.unwrap();
            sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *lock)
                .await
                .unwrap();
            let started = Instant::now();
            repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                Duration::from_secs(1),
            )
            .await;
            let took = started.elapsed();
            lock.rollback().await.unwrap();
            if idle {
                assert!(took < Duration::from_millis(500), "{case}: {took:?}");
            } else {
                assert!(took >= Duration::from_millis(800), "{case}: {took:?}");
            }
        }
    }

    /// A block whose `eth_getLogs` answers no log at all (a backend that
    /// lags, or has pruned it) is evidence missing, not a contradiction: its
    /// event is deferred with no disagreement, and confirmed once the logs
    /// are served and it is due.
    #[tokio::test]
    async fn an_empty_log_answer_is_no_disagreement() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.empty_logs.lock().unwrap().insert(97_780_435);
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!((done.confirmed, done.disagreed), (2, 0), "{done:?}");
        let deferred: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.curation_attestation_retry WHERE block_number = 97780435",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(deferred, 1);
        chain.empty_logs.lock().unwrap().clear();
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        assert!(disagreements(&pool).await.is_empty());
    }

    /// An event whose block the chain answers with no log at all, read after
    /// read, is evidence missing until its tenth such read in a row
    /// (`ABSENT_AFTER`), which records a `missing:` disagreement: an event
    /// that is not on the chain as stored, or a backend that lacks the block,
    /// shows in the counts instead of being deferred for good. Only empty
    /// answers count, apart from the deferral's attempts: missing evidence
    /// of another kind before them (log reads failing, the subgraph refusing
    /// the negative's height) counts for nothing, and one between them ends
    /// the run. A failed transaction read is not among them: it keeps the
    /// log's evidence, so the log is not asked again. The scan's work is then
    /// done and the gate goes quiet; once the chain answers, the next scan
    /// settles the event. As a positive (its curation attested) and as a
    /// negative (none).
    #[tokio::test]
    async fn an_event_the_chain_never_answers_is_disputed_after_ten_reads() {
        use super::super::curation_attestation::idle_now;
        use std::sync::atomic::Ordering;
        let fixture = curation_fixture();
        let due = "UPDATE shop.curation_attestation_retry \
                   SET retry_after = timezone('UTC', now()) - interval '1 second'";
        let ten = ["empty"; 10];
        // Nine log reads failing (HTTP errors), five empty answers, one more
        // failure, then ten empty answers: disputed on the last alone.
        let broken: Vec<&str> = ["failed"; 9]
            .into_iter()
            .chain(["empty"; 5])
            .chain(["failed"])
            .chain(ten)
            .collect();
        let refused_first: Vec<&str> = ["refused"; 9].into_iter().chain(ten).collect();
        for (case, script) in [
            ("attested", ten.to_vec()),
            ("a negative", ten.to_vec()),
            (
                "attested, after failed log reads and with its run broken",
                broken.clone(),
            ),
            (
                "a negative, after failed log reads and with its run broken",
                broken,
            ),
            ("a negative, after nine refused heights", refused_first),
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            let (rpc_url, chain, graph_url, graph) = if case.starts_with("attested") {
                pre_upgrade(&pool, &fixture).await;
                let (rpc_url, chain) =
                    curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
                let (graph_url, graph) = graph_rpc(graph_of(&fixture)).await;
                (rpc_url, chain, graph_url, graph)
            } else {
                all_negatives(&pool, false).await
            };
            for (read, outcome) in script.iter().enumerate() {
                chain.empty_logs.lock().unwrap().clear();
                chain.poison.lock().unwrap().clear();
                graph.refuse_height.store(0, Ordering::SeqCst);
                match *outcome {
                    "empty" => {
                        chain.empty_logs.lock().unwrap().insert(97_780_435);
                    }
                    "failed" => {
                        chain.poison.lock().unwrap().insert(97_780_435);
                    }
                    "refused" => graph.refuse_height.store(97_780_435, Ordering::SeqCst),
                    other => unreachable!("no script word {other}"),
                }
                sqlx::query(due).execute(&pool).await.unwrap();
                repair(&pool, &rpc_url, &graph_url, 1000).await;
                let disputed = !disagreements(&pool).await.is_empty();
                assert_eq!(
                    disputed,
                    read + 1 == script.len(),
                    "{case}: disputed after read {} ({outcome})",
                    read + 1
                );
            }
            assert_eq!(disagreements(&pool).await, [(97_780_435, 8)], "{case}");
            assert!(
                reasons(&pool).await[0].starts_with(
                    "missing: the chain answered no log for block 97780435's collections in 10 reads in a row"
                ),
                "{case}: {:?}",
                reasons(&pool).await
            );
            // The scan's work is done: the next attempt records nothing to do.
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert!(idle_now(&pool).await, "{case}: quiet");
            // Once the chain answers, the next scan settles it.
            chain.empty_logs.lock().unwrap().clear();
            sqlx::query(
                "UPDATE shop.curation_attestation \
                 SET negatives_at = negatives_at - interval '25 hours', debt_checked_at = NULL",
            )
            .execute(&pool)
            .await
            .unwrap();
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(counts(&pool).await.rowless, 0, "{case}");
            assert!(disagreements(&pool).await.is_empty(), "{case}");
        }
    }

    /// Two attempts on the same scan that read the event's ninth and tenth
    /// empty answers together (both having read eight before) dispute it:
    /// the run is extended, and the threshold decided, from the count each
    /// save writes under the scan's lock, so the second sees the first's.
    /// Here both reads meet at the RPC, and both saves are held until each
    /// is waiting on the other's, so neither can decide before the other
    /// has read.
    #[tokio::test]
    async fn two_attempts_reading_the_tenth_empty_answer_together_dispute_it() {
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.empty_logs.lock().unwrap().insert(97_780_435);
        let due = "UPDATE shop.curation_attestation_retry \
                   SET retry_after = timezone('UTC', now()) - interval '1 second'";
        for _ in 0..8 {
            sqlx::query(due).execute(&pool).await.unwrap();
            repair(&pool, &rpc_url, &graph_url, 1000).await;
        }
        let run = "SELECT reads FROM shop.curation_attestation_absent \
                   WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        assert_eq!(
            sqlx::query_scalar::<_, i32>(run)
                .fetch_one(&pool)
                .await
                .unwrap(),
            8
        );
        sqlx::query(due).execute(&pool).await.unwrap();
        *chain.empty_meet.lock().unwrap() = Some(Arc::new(tokio::sync::Barrier::new(2)));
        let mut holder = pool.begin().await.unwrap();
        let held: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        sqlx::query("LOCK TABLE shop.curation_attestation_absent IN SHARE MODE")
            .execute(&mut *holder)
            .await
            .unwrap();
        let attempt = || {
            let (pool, rpc_url, graph_url) = (pool.clone(), rpc_url.clone(), graph_url.clone());
            tokio::spawn(async move {
                repair_within(
                    &pool,
                    &rpc_url,
                    &graph_url,
                    1000,
                    usize::MAX,
                    Duration::from_secs(12),
                )
                .await
            })
        };
        let (first, second) = (attempt(), attempt());
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let queued: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity t \
                                    JOIN pg_stat_activity s ON t.pid = ANY (pg_blocking_pids(s.pid)) \
                                    WHERE s.datname = current_database() AND $1 = ANY (pg_blocking_pids(t.pid)))",
                )
                .bind(held)
                .fetch_one(&pool)
                .await
                .unwrap();
                if queued {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both attempts at their saves, one waiting on the other's");
        holder.rollback().await.unwrap();
        first.await.unwrap();
        second.await.unwrap();
        let left: Option<i32> = sqlx::query_scalar(run).fetch_optional(&pool).await.unwrap();
        let deferred: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.curation_attestation_retry \
             WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (disagreements(&pool).await, left, deferred),
            (vec![(97_780_435, 8)], None, 0),
            "disputed on the tenth, its run ended, no deferral left"
        );
    }

    /// An answer still in flight once the event is disputed leaves it
    /// settled: after nine empty answers, two attempts read the tenth and
    /// the eleventh together; the first save disputes it, and the second,
    /// waiting on the scan's lock, writes neither a new run nor a deferral
    /// for it, so no count reads it as deferred.
    #[tokio::test]
    async fn an_answer_in_flight_after_the_tenth_leaves_the_dispute_settled() {
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(8).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.empty_logs.lock().unwrap().insert(97_780_435);
        let due = "UPDATE shop.curation_attestation_retry \
                   SET retry_after = timezone('UTC', now()) - interval '1 second'";
        for _ in 0..9 {
            sqlx::query(due).execute(&pool).await.unwrap();
            repair(&pool, &rpc_url, &graph_url, 1000).await;
        }
        let run = "SELECT reads FROM shop.curation_attestation_absent \
                   WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        assert_eq!(
            sqlx::query_scalar::<_, i32>(run)
                .fetch_one(&pool)
                .await
                .unwrap(),
            9
        );
        sqlx::query(due).execute(&pool).await.unwrap();
        *chain.empty_meet.lock().unwrap() = Some(Arc::new(tokio::sync::Barrier::new(2)));
        let mut holder = pool.begin().await.unwrap();
        let held: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *holder)
            .await
            .unwrap();
        sqlx::query("LOCK TABLE shop.curation_attestation_absent IN SHARE MODE")
            .execute(&mut *holder)
            .await
            .unwrap();
        let attempt = || {
            let (pool, rpc_url, graph_url) = (pool.clone(), rpc_url.clone(), graph_url.clone());
            tokio::spawn(async move {
                repair_within(
                    &pool,
                    &rpc_url,
                    &graph_url,
                    1000,
                    usize::MAX,
                    Duration::from_secs(12),
                )
                .await
            })
        };
        let (first, second) = (attempt(), attempt());
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let queued: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity t \
                                    JOIN pg_stat_activity s ON t.pid = ANY (pg_blocking_pids(s.pid)) \
                                    WHERE s.datname = current_database() AND $1 = ANY (pg_blocking_pids(t.pid)))",
                )
                .bind(held)
                .fetch_one(&pool)
                .await
                .unwrap();
                if queued {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both attempts at their saves, one waiting on the other's");
        holder.rollback().await.unwrap();
        first.await.unwrap();
        second.await.unwrap();
        let left: Option<i32> = sqlx::query_scalar(run).fetch_optional(&pool).await.unwrap();
        let deferred: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.curation_attestation_retry \
             WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (disagreements(&pool).await, left, deferred),
            (vec![(97_780_435, 8)], None, 0),
            "one dispute, no run, no deferral"
        );
    }

    /// A read whose event another attempt settles meanwhile (disputes it
    /// under this scan, or gives it its row) writes no run of empty answers
    /// and no deferral for it: an empty answer and a failed transaction
    /// read alike, each landing after the other attempt's write (here, as
    /// the attempt's log read is answered).
    #[tokio::test]
    async fn a_read_for_an_event_settled_meanwhile_leaves_it_settled() {
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e").to_ascii_lowercase();
        let disputed = "INSERT INTO shop.curation_disagreement (network, block_number, log_index, reason, scan_id) \
                        SELECT 'matic', 97780435, 8, 'contradicts: another attempt', scan_id \
                        FROM shop.curation_attestation"
            .to_string();
        let resolved = format!(
            "INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved) \
             VALUES ('matic', 97780435, 8, '{later}', 0, true)"
        );
        for (case, settle) in [
            ("an empty answer, disputed meanwhile", &disputed),
            ("a failed transaction read, disputed meanwhile", &disputed),
            ("an empty answer, given its row meanwhile", &resolved),
            (
                "a failed transaction read, given its row meanwhile",
                &resolved,
            ),
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            if case.starts_with("an empty answer") {
                chain.empty_logs.lock().unwrap().insert(97_780_435);
            } else {
                chain.tx_errors.lock().unwrap().insert(97_780_435);
            }
            *chain.meanwhile.lock().unwrap() = Some((pool.clone(), vec![settle.clone()]));
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert!(chain.meanwhile.lock().unwrap().is_none(), "{case}: settled");
            let left: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM shop.curation_attestation_absent \
                         WHERE block_number = 97780435 AND log_index = 8), \
                        (SELECT count(*) FROM shop.curation_attestation_retry \
                         WHERE block_number = 97780435 AND log_index = 8)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(left, (0, 0), "{case}: (run, deferral) written for it");
            // And the other attempt's settlement stands.
            let stands: (i64, i64) = sqlx::query_as(
                "SELECT (SELECT count(*) FROM shop.curation_disagreement d JOIN shop.curation_attestation a \
                           ON a.network = d.network AND a.scan_id = d.scan_id \
                         WHERE d.block_number = 97780435 AND d.log_index = 8), \
                        (SELECT count(*) FROM shop.collection_event_tx \
                         WHERE block_number = 97780435 AND log_index = 8 AND resolved)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            let expected = if case.ends_with("disputed meanwhile") {
                (1, 0)
            } else {
                (0, 1)
            };
            assert_eq!(stands, expected, "{case}: (this scan's dispute, row)");
        }
    }

    /// The scan's negatives are checked in the attempt that settles the
    /// last of them, though an empty answer for another event came back
    /// meanwhile settled by another attempt: only an absent event still
    /// deferred (its run written short of the threshold) keeps the
    /// negatives open.
    #[tokio::test]
    async fn an_absent_event_settled_meanwhile_holds_back_no_negatives_check() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, chain, graph_url, _) = all_negatives(&pool, false).await;
        chain.empty_logs.lock().unwrap().insert(97_780_435);
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "INSERT INTO shop.curation_disagreement (network, block_number, log_index, reason, scan_id) \
                 SELECT 'matic', 97780435, 8, 'contradicts: another attempt', scan_id \
                 FROM shop.curation_attestation"
                    .into(),
            ],
        ));
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert!(
            chain.meanwhile.lock().unwrap().is_none(),
            "settled meanwhile"
        );
        assert_eq!(done.negatives, 2, "{done:?}");
        let checked: bool =
            sqlx::query_scalar("SELECT negatives_at IS NOT NULL FROM shop.curation_attestation")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(checked, "the negatives are checked in this attempt");
    }

    /// A settlement in flight does not undo another attempt's of the same
    /// scan: a confirmation landing after a dispute of this scan publishes
    /// nothing and leaves the dispute standing (until a later scan confirms
    /// the event, which clears it), and a contradiction landing after the
    /// event got its row disputes nothing. Each other write lands as this
    /// attempt's log read is answered.
    #[tokio::test]
    async fn a_settlement_in_flight_does_not_undo_another() {
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        for case in [
            "a confirmation after a dispute",
            "a contradiction after a row",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            let meanwhile = if case == "a confirmation after a dispute" {
                "INSERT INTO shop.curation_disagreement (network, block_number, log_index, reason, scan_id) \
                 SELECT 'matic', 97780435, 8, 'missing: another attempt', scan_id FROM shop.curation_attestation"
                    .to_string()
            } else {
                txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
                txs[&later]["from"] = json!(OLDER);
                format!(
                    "INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved) \
                     VALUES ('matic', 97780435, 8, '{}', 0, true)",
                    later.to_ascii_lowercase()
                )
            };
            let (rpc_url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            *chain.meanwhile.lock().unwrap() = Some((pool.clone(), vec![meanwhile]));
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert!(chain.meanwhile.lock().unwrap().is_none(), "{case}: landed");
            let state = || async {
                sqlx::query_as::<_, (i64, i64)>(
                    "SELECT (SELECT count(*) FROM shop.collection_event_tx \
                             WHERE block_number = 97780435 AND log_index = 8 AND resolved), \
                            (SELECT count(*) FROM shop.curation_disagreement \
                             WHERE block_number = 97780435 AND log_index = 8)",
                )
                .fetch_one(&pool)
                .await
                .unwrap()
            };
            if case == "a confirmation after a dispute" {
                assert_eq!(state().await, (0, 1), "{case}: (row, dispute)");
                // The next scan confirms it, and clears the dispute.
                sqlx::query(
                    "UPDATE shop.curation_attestation \
                     SET negatives_at = timezone('UTC', now()) - interval '2 days', debt_checked_at = NULL",
                )
                .execute(&pool)
                .await
                .unwrap();
                assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
                assert_eq!(state().await, (1, 0), "{case}: recovered by the next scan");
                assert_eq!(scan_id(&pool).await, 2);
            } else {
                assert_eq!(state().await, (1, 0), "{case}: (row, dispute)");
            }
        }
    }

    /// A read that finds the event's log ends its run of empty answers,
    /// though the attempt's time runs out before the log's transaction is
    /// read: the log's evidence is kept, and the run is gone.
    #[tokio::test]
    async fn a_found_log_ends_the_empty_run_though_its_transaction_is_not_read() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.empty_logs.lock().unwrap().insert(97_780_435);
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        let run = "SELECT reads FROM shop.curation_attestation_absent \
                   WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        assert_eq!(
            sqlx::query_scalar::<_, i32>(run)
                .fetch_one(&pool)
                .await
                .unwrap(),
            1
        );
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        chain.empty_logs.lock().unwrap().clear();
        // 650 ms an answer in a 1.5 s attempt: the log is read, its
        // transaction not.
        chain.delay_ms.store(650, Ordering::SeqCst);
        repair_within(
            &pool,
            &rpc_url,
            &graph_url,
            1000,
            usize::MAX,
            std::time::Duration::from_millis(1500),
        )
        .await;
        let kept: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.curation_attestation_log \
             WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(kept, 1, "the log was read, and its evidence kept");
        let left: Option<i32> = sqlx::query_scalar(run).fetch_optional(&pool).await.unwrap();
        assert_eq!(left, None, "the read that found the log ended the run");
    }

    /// Heights refused alone are no outage once the subgraph has proven a
    /// height of this scan before: only their events wait their own backoff,
    /// and the repair does not back off. Here, after a height proven in an
    /// earlier attempt (for an event settled since), the subgraph refuses
    /// both of the scan's remaining heights, each asked alone.
    #[tokio::test]
    async fn heights_refused_after_others_were_proven_are_no_outage() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, _, graph_url, graph) = all_negatives(&pool, false).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1000, 0).await,
            Default::default(),
            "pinned"
        );
        sqlx::query(
            "INSERT INTO shop.curation_attestation_height (network, block_number, block_hash) \
             VALUES ('matic', 97700000, $1)",
        )
        .bind(format!("0x{:064x}", 0x5eed))
        .execute(&pool)
        .await
        .unwrap();
        graph.refuse_heights.store(true, Ordering::SeqCst);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 0);
        let state: (i32, bool, i64, i64) = sqlx::query_as(
            "SELECT (SELECT failures FROM shop.curation_attestation), \
                    (SELECT retry_after IS NOT NULL FROM shop.curation_attestation), \
                    (SELECT count(*) FROM shop.curation_attestation_retry), \
                    (SELECT count(*) FROM shop.curation_disagreement)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (0, false, 3, 0), "deferred, not backed off");
    }

    /// Debt above the finished scan's pin (an event stored at a block the
    /// pinned view does not reach) gets a new scan at a checkpoint covering
    /// it. While the walk has retained none, the pin fails and the repair
    /// backs off, the old scan and its rows untouched; once one is retained
    /// and served, the new scan is pinned there.
    #[tokio::test]
    async fn debt_above_the_pin_waits_for_a_checkpoint_covering_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let newer = (
            97_940_000_i64,
            "0x00000000000000000000000000000000000000000000000000000000000ab1e6",
        );
        let mut graph = graph_of(&fixture);
        graph.at = (newer.0, newer.1.into());
        graph.also = vec![(PIN.0, PIN.1.into())];
        let (graph_url, _) = graph_rpc(graph).await;
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 3);
        let scan = scan_id(&pool).await;
        sqlx::query(
            "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, \
                 contract_address, item_id, account, previous_account, flag, amount, max_supply, rarity, \
                 beneficiary, metadata, content_hash) \
             SELECT network, 97920000, log_index, block_time, kind, contract_address, item_id, account, \
                    previous_account, flag, amount, max_supply, rarity, beneficiary, metadata, '0xfeed' \
             FROM shop.collection_event WHERE block_number = 97732792 AND log_index = 9",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        let state: (i64, i32, bool, i64, i64) = sqlx::query_as(
            "SELECT scan_id, failures, retry_after IS NOT NULL, \
                    (SELECT count(*) FROM shop.collection_event_tx WHERE resolved), \
                    (SELECT count(*) FROM shop.curation_disagreement) \
             FROM shop.curation_attestation",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (scan, 1, true, 3, 0), "no checkpoint covers it yet");
        sqlx::query(
            "INSERT INTO shop.chain_checkpoint (indexer, network, block_number, block_hash, block_time) \
             VALUES ('collections', 'matic', $1, $2, 0)",
        )
        .bind(newer.0)
        .bind(newer.1)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE shop.curation_attestation SET retry_after = NULL")
            .execute(&pool)
            .await
            .unwrap();
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        let pinned: (i64, i64) =
            sqlx::query_as("SELECT scan_id, block_number FROM shop.curation_attestation")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(pinned, (scan + 1, newer.0), "a new scan covers it");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// A finished scan whose only work left is a staged curation deferred
    /// (its transaction read failed) and not yet due has nothing to do: the
    /// next attempt records that and the gate goes quiet, on the same scan.
    /// Once due, the staged events are confirmed by that scan.
    #[tokio::test]
    async fn a_finished_scan_waiting_on_a_deferral_is_quiet() {
        use super::super::curation_attestation::idle_now;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.tx_errors.lock().unwrap().insert(97_732_792);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        let scan = scan_id(&pool).await;
        let (finished, checked): (bool, bool) = sqlx::query_as(
            "SELECT finished_at IS NOT NULL, negatives_at IS NOT NULL FROM shop.curation_attestation",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((finished, checked), (true, true));
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        assert!(idle_now(&pool).await, "quiet while the deferral runs");
        assert_eq!(scan_id(&pool).await, scan, "no new scan");
        chain.tx_errors.lock().unwrap().clear();
        for statement in [
            "UPDATE shop.curation_attestation_retry SET retry_after = timezone('UTC', now()) - interval '1 second'",
            "UPDATE shop.curation_attestation SET debt_checked_at = debt_checked_at - interval '61 seconds'",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 2);
        assert_eq!(scan_id(&pool).await, scan);
    }

    /// The subgraph's text is checked before it is staged, and bounded
    /// wherever it is quoted: a curation whose curator is not an address is
    /// unreadable, so it disputes the event it names; one with an id of
    /// several kilobytes disputes it too, quoted in a reason a few hundred
    /// bytes long.
    #[tokio::test]
    async fn the_subgraphs_text_is_checked_and_bounded() {
        let fixture = curation_fixture();
        for case in ["a curator not an address", "an id of several kilobytes"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            for c in &mut graph.curations {
                let id = c["id"].as_str().unwrap().to_string();
                if id.ends_with("-8") {
                    match case {
                        "a curator not an address" => c["curator"]["id"] = json!("<b>curator</b>"),
                        _ => {
                            let parts: Vec<&str> = id.split('-').collect();
                            // Its own hash, so it keeps its place in id order.
                            c["id"] = json!(format!(
                                "{}-{}{}-{}",
                                parts[0],
                                parts[1],
                                "f".repeat(5_000),
                                parts[2]
                            ));
                        }
                    }
                }
            }
            let (graph_url, _) = graph_rpc(graph).await;
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!((done.confirmed, done.disagreed), (2, 1), "{case}: {done:?}");
            let why = reasons(&pool).await;
            assert!(
                matches!(why.as_slice(), [r] if r.starts_with("malformed:") && r.len() < 600),
                "{case}: {why:?}"
            );
        }
    }

    /// A curation whose collection is no address names no event, so its
    /// page cannot be read whole: the scan keeps its position and backs off,
    /// with nothing staged, confirmed or disputed.
    #[tokio::test]
    async fn a_curation_naming_no_address_makes_its_page_unreadable() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut graph = graph_of(&fixture);
        for c in &mut graph.curations {
            let id = c["id"].as_str().unwrap().to_string();
            if id.ends_with("-8") {
                // The same collection with its last digit no hex digit.
                let collection = c["collection"]["id"].as_str().unwrap();
                let bad = format!("{}g", &collection[..collection.len() - 1]);
                c["id"] = json!(id.replacen(collection, &bad, 1));
                c["collection"]["id"] = json!(bad);
            }
        }
        graph
            .curations
            .sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let (graph_url, _) = graph_rpc(graph).await;
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        let (failures, staged, disputes): (i32, i64, i64) = sqlx::query_as(
            "SELECT (SELECT failures FROM shop.curation_attestation), \
                    (SELECT count(*) FROM shop.curation_attestation_staged), \
                    (SELECT count(*) FROM shop.curation_disagreement)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((failures, staged, disputes), (1, 0, 0));
    }

    /// Debt stored after a scan finished (an event the walk stored without
    /// its row, whose curation the subgraph has but the scan never read) is
    /// read by a new scan within a minute of the last debt check: the
    /// finished scan does not account for it, so it is pinned anew, its pages
    /// read again, and the event confirmed. Until then the gate stays idle.
    #[tokio::test]
    async fn debt_stored_after_a_finished_scan_is_read_by_a_new_scan_within_a_minute() {
        use super::super::curation_attestation::idle_now;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        sqlx::query("DELETE FROM shop.collection_event")
            .execute(&pool)
            .await
            .unwrap();
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        let rows: Vec<_> = curation_rows(&fixture)
            .into_iter()
            .map(|r| CollectionEvent { tx_hash: None, ..r })
            .collect();
        let first: Vec<_> = rows
            .iter()
            .filter(|r| !(r.block_number == 97_732_792 && r.log_index == 9))
            .cloned()
            .collect();
        let a_minute_later = "UPDATE shop.curation_attestation \
                              SET debt_checked_at = debt_checked_at - interval '61 seconds'";
        insert_events(&mut pool.acquire().await.unwrap(), ChainNet::Matic, &first)
            .await
            .unwrap();
        sqlx::query(a_minute_later).execute(&pool).await.unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 2);
        // The next attempt finds nothing to do, and records it.
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        assert!(idle_now(&pool).await);
        let scan: i64 = sqlx::query_scalar("SELECT scan_id FROM shop.curation_attestation")
            .fetch_one(&pool)
            .await
            .unwrap();
        insert_events(&mut pool.acquire().await.unwrap(), ChainNet::Matic, &rows)
            .await
            .unwrap();
        assert_eq!(counts(&pool).await.rowless, 1);
        assert!(idle_now(&pool).await, "within the minute");
        sqlx::query(a_minute_later).execute(&pool).await.unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        let rescanned: i64 = sqlx::query_scalar("SELECT scan_id FROM shop.curation_attestation")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rescanned, scan + 1, "a new scan read it");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// A scan settles only the candidates it covers: those owed, as they
    /// are, when it was pinned. An event the walk stores during a scan
    /// (without its row), whether before its curation's page is read, after
    /// it, or after the last page but before the negatives are checked,
    /// might have its curation on a page read before it was owed, so that
    /// scan neither stages, confirms nor disputes it. Once the scan is done,
    /// the next one, pinned for it, confirms it, with the subgraph's and the
    /// chain's evidence the same throughout.
    #[tokio::test]
    async fn an_event_stored_during_a_scan_is_settled_by_the_next() {
        use std::sync::atomic::Ordering;
        let fixture = curation_fixture();
        let a_minute_later = "UPDATE shop.curation_attestation \
                              SET debt_checked_at = debt_checked_at - interval '61 seconds'";
        for case in [
            "before its page",
            "after its page",
            "after the pages, before the negatives",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            // At one curation a page, by id: block 97,780,435's on page 1,
            // block 97,732,792's (log indexes 10, then 9) on pages 2 and 3.
            let late = match case {
                "before its page" => (97_732_792, 9),
                _ => (97_780_435, 8),
            };
            let logs = curation_logs_of(&fixture);
            let mut txs = fixture["transactions"].clone();
            let mut graph = graph_of(&fixture);
            for log in &logs {
                graph.hashes.insert(
                    hex_field(log, "blockNumber").unwrap(),
                    log["blockHash"].as_str().unwrap().to_string(),
                );
            }
            if case == "after the pages, before the negatives" {
                // Block 97,732,792's two events are negatives (their
                // transaction calls no committee function, and no curation
                // names it) whose height the subgraph refuses for now.
                let hash = logs
                    .iter()
                    .find(|l| hex_field(l, "blockNumber") == Some(97_732_792))
                    .unwrap()["transactionHash"]
                    .as_str()
                    .unwrap()
                    .to_string();
                txs[&hash]["input"] = json!("0xa9059cbb");
                let named = hash.to_ascii_lowercase();
                graph.curations.retain(|c| {
                    !c["id"]
                        .as_str()
                        .unwrap()
                        .to_ascii_lowercase()
                        .contains(&named)
                });
            }
            let (rpc_url, _) = curation_rpc(txs, logs).await;
            let (graph_url, graph) = graph_rpc(graph).await;
            sqlx::query(
                "DELETE FROM shop.collection_event WHERE block_number = $1 AND log_index = $2",
            )
            .bind(late.0)
            .bind(late.1)
            .execute(&pool)
            .await
            .unwrap();
            if case == "after the pages, before the negatives" {
                graph.refuse_height.store(97_732_792, Ordering::SeqCst);
                repair(&pool, &rpc_url, &graph_url, 1000).await;
                let (finished, checked): (bool, bool) = sqlx::query_as(
                    "SELECT finished_at IS NOT NULL, negatives_at IS NOT NULL FROM shop.curation_attestation",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!((finished, checked), (true, false), "{case}");
            } else {
                assert_eq!(
                    repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
                    1,
                    "{case}"
                );
            }
            let scan = scan_id(&pool).await;
            let rows: Vec<_> = curation_rows(&fixture)
                .into_iter()
                .filter(|r| (r.block_number, r.log_index) == late)
                .map(|r| CollectionEvent { tx_hash: None, ..r })
                .collect();
            assert_eq!(rows.len(), 1, "{case}");
            insert_events(&mut pool.acquire().await.unwrap(), ChainNet::Matic, &rows)
                .await
                .unwrap();
            graph.refuse_height.store(0, Ordering::SeqCst);
            sqlx::query(
                "UPDATE shop.curation_attestation_retry \
                 SET retry_after = timezone('UTC', now()) - interval '1 second'",
            )
            .execute(&pool)
            .await
            .unwrap();
            let mut attempts = 0;
            while counts(&pool).await.rowless > 0 {
                attempts += 1;
                assert!(attempts <= 4, "{case}: unsettled after 4 attempts");
                sqlx::query(a_minute_later).execute(&pool).await.unwrap();
                repair(&pool, &rpc_url, &graph_url, 1000).await;
                assert_eq!(reasons(&pool).await, Vec::<String>::new(), "{case}");
            }
            let curator: Option<String> = sqlx::query_scalar(
                "SELECT curator FROM shop.collection_event_tx \
                 WHERE resolved AND block_number = $1 AND log_index = $2",
            )
            .bind(late.0)
            .bind(late.1)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(curator.is_some(), "{case}: confirmed on its curation");
            assert_eq!(scan_id(&pool).await, scan + 1, "{case}: by the next scan");
        }
    }

    /// A scan pinned above the finalized height an attempt is given (read
    /// behind the one it was pinned at) waits: the attempt reads no page, so
    /// none is matched against candidates missing from it. At the height
    /// again, the scan goes on.
    #[tokio::test]
    async fn a_scan_above_the_finalized_height_waits() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
            1
        );
        let scan = scan_id(&pool).await;
        let index = crate::chain_index::ChainIndex::new(
            crate::http::Outbound::for_tests(),
            crate::chain_index::IndexSettings::for_tests(),
        );
        index.allow_loopback_for_tests();
        let http = crate::http::Outbound::for_tests();
        let behind = super::super::curation_attestation::attest_within(
            &pool,
            &Rpc::at(&http, &rpc_url),
            Some(super::super::curation_attestation::Graph {
                index: &index,
                url: &graph_url,
            }),
            u64::try_from(PIN.0).unwrap() - 1,
            std::time::Duration::from_secs(5),
            1,
            usize::MAX,
        )
        .await
        .unwrap();
        assert_eq!(behind, Default::default());
        assert_eq!(counts(&pool).await.rowless, 3);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1).await.confirmed, 3);
        assert_eq!(scan_id(&pool).await, scan, "the same scan went on");
    }

    /// A covered event the scan does not owe as it was pinned while its
    /// curation's page is read is matched against that page by no attempt,
    /// so the scan drops its coverage before reading it, and never judges
    /// it again, even once it is owed as it was. Two cases with the target
    /// (block 97,732,792, log 9: page 3 at one curation a page) unchanged
    /// in the end: out of the candidates rule for a while (an earlier
    /// rescue of its item with the same content hash, then one with
    /// another), and changed in place and back. Never disputed, it is
    /// confirmed by the next scan, with the subgraph's and the chain's
    /// evidence the same throughout.
    #[tokio::test]
    async fn a_covered_event_missing_while_its_page_is_read_is_left_to_the_next_scan() {
        let fixture = curation_fixture();
        let a_minute_later = "UPDATE shop.curation_attestation \
                              SET debt_checked_at = debt_checked_at - interval '61 seconds'";
        for case in ["out of the candidates rule", "changed in place"] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let logs = curation_logs_of(&fixture);
            let mut graph = graph_of(&fixture);
            for log in &logs {
                graph.hashes.insert(
                    hex_field(log, "blockNumber").unwrap(),
                    log["blockHash"].as_str().unwrap().to_string(),
                );
            }
            let (rpc_url, _) = curation_rpc(fixture["transactions"].clone(), logs).await;
            let (graph_url, _) = graph_rpc(graph).await;
            let target = curation_rows(&fixture)
                .into_iter()
                .find(|r| r.block_number == 97_732_792 && r.log_index == 9)
                .unwrap();
            let original: Option<String> = sqlx::query_scalar(
                "SELECT metadata FROM shop.collection_event WHERE block_number = 97732792 AND log_index = 9",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await.pages,
                1,
                "{case}"
            );
            let scan = scan_id(&pool).await;
            // Missing while pages 2 and 3 are read.
            match case {
                "out of the candidates rule" => {
                    let same = CollectionEvent {
                        block_number: target.block_number - 2,
                        tx_hash: Some(format!("0x{:064x}", 6001)),
                        ..target.clone()
                    };
                    insert_events(&mut pool.acquire().await.unwrap(), ChainNet::Matic, &[same])
                        .await
                        .unwrap();
                }
                _ => {
                    sqlx::query(
                        "UPDATE shop.collection_event SET metadata = 'interim' \
                         WHERE block_number = 97732792 AND log_index = 9",
                    )
                    .execute(&pool)
                    .await
                    .unwrap();
                }
            }
            assert_eq!(
                repair_pages(&pool, &rpc_url, &graph_url, 1, 2).await.pages,
                2,
                "{case}"
            );
            // Owed as it was pinned again.
            match case {
                "out of the candidates rule" => {
                    let other = CollectionEvent {
                        block_number: target.block_number - 1,
                        content_hash: Some("another content hash".into()),
                        tx_hash: Some(format!("0x{:064x}", 6002)),
                        ..target.clone()
                    };
                    insert_events(
                        &mut pool.acquire().await.unwrap(),
                        ChainNet::Matic,
                        &[other],
                    )
                    .await
                    .unwrap();
                }
                _ => {
                    sqlx::query(
                        "UPDATE shop.collection_event SET metadata = $1 \
                         WHERE block_number = 97732792 AND log_index = 9",
                    )
                    .bind(&original)
                    .execute(&pool)
                    .await
                    .unwrap();
                }
            }
            assert_eq!(counts(&pool).await.rowless, 3, "{case}: owed again");
            let mut attempts = 0;
            while counts(&pool).await.rowless > 0 {
                attempts += 1;
                assert!(attempts <= 4, "{case}: unsettled after 4 attempts");
                sqlx::query(a_minute_later).execute(&pool).await.unwrap();
                repair(&pool, &rpc_url, &graph_url, 1000).await;
                assert_eq!(reasons(&pool).await, Vec::<String>::new(), "{case}");
            }
            let curator: Option<String> = sqlx::query_scalar(
                "SELECT curator FROM shop.collection_event_tx \
                 WHERE resolved AND block_number = 97732792 AND log_index = 9",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(curator.is_some(), "{case}: confirmed on its curation");
            assert_eq!(scan_id(&pool).await, scan + 1, "{case}: by the next scan");
        }
    }

    /// A staged curation of an event the scan no longer covers holds nothing
    /// back. Block 97,732,792's two events are staged, their transaction
    /// reads failing at first; log 9 then leaves the candidates rule (an
    /// earlier rescue of its item with the same content hash), so the next
    /// attempt drops its coverage and confirms log 10 alone. With only a
    /// dispute left (block 97,780,435's curator contradicted), the scan has
    /// nothing to do: the attempt after records it, and the gate is idle,
    /// though log 9's staged curation is still there.
    #[tokio::test]
    async fn a_staged_curation_the_scan_no_longer_covers_holds_nothing_back() {
        use super::super::curation_attestation::idle_now;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let mut txs = fixture["transactions"].clone();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
        txs[&later]["from"] = json!(OLDER);
        let (rpc_url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        chain.tx_errors.lock().unwrap().insert(97_732_792);
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!((done.confirmed, done.disagreed), (0, 1), "{done:?}");
        let target = curation_rows(&fixture)
            .into_iter()
            .find(|r| r.block_number == 97_732_792 && r.log_index == 9)
            .unwrap();
        let same = CollectionEvent {
            block_number: target.block_number - 2,
            tx_hash: Some(format!("0x{:064x}", 6001)),
            ..target
        };
        insert_events(&mut pool.acquire().await.unwrap(), ChainNet::Matic, &[same])
            .await
            .unwrap();
        chain.tx_errors.lock().unwrap().clear();
        let due = "UPDATE shop.curation_attestation_retry \
                   SET retry_after = timezone('UTC', now()) - interval '1 second'";
        sqlx::query(due).execute(&pool).await.unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed, 1);
        let staged: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.curation_attestation_staged \
             WHERE block_number = 97732792 AND log_index = 9",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(staged, 1, "log 9's staged curation is still there");
        assert!(!idle_now(&pool).await);
        sqlx::query(due).execute(&pool).await.unwrap();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        assert!(idle_now(&pool).await, "nothing to do was recorded");
        assert_eq!(disagreements(&pool).await, [(97_780_435, 8)]);
    }

    /// The old scan writes nothing for an event that loses its coverage
    /// while the scan reads for it: replaced (deleted and stored again, the
    /// same fields; its coverage goes with the old event), or its coverage
    /// dropped by another attempt that did not owe it. Every write the scan
    /// makes for an event (its row, a dispute, a deferral, its staging, kept
    /// log evidence) requires the scan to cover it as it was judged.
    /// Replaced during the RPC read of a confirmation, of a confirmation the
    /// chain contradicts, or of one whose transaction read fails, or during
    /// the read of its curation's page, plain or contradicting it, and with
    /// its coverage dropped during its page read or its confirmation, it gets
    /// no row, no dispute, no deferral and no staging from that scan. The
    /// next scan settles it.
    #[tokio::test]
    async fn an_event_losing_its_coverage_during_a_read_gets_nothing_from_the_old_scan() {
        const REPLACE: &str = "WITH old AS (DELETE FROM shop.collection_event \
                                            WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8 RETURNING *) \
                               INSERT INTO shop.collection_event SELECT * FROM old";
        const DROP: &str = "DELETE FROM shop.curation_attestation_covered \
                            WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        let fixture = curation_fixture();
        let a_minute_later = "UPDATE shop.curation_attestation \
                              SET debt_checked_at = debt_checked_at - interval '61 seconds'";
        for case in [
            "confirmed",
            "disputed",
            "deferred",
            "staged",
            "disputed by its page",
            "dropped during its page read",
            "dropped during its confirmation",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let mut txs = fixture["transactions"].clone();
            if case == "disputed" {
                let later = fixture_hash(&fixture, "0x3c860d157e");
                txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
                txs[&later]["from"] = json!(OLDER);
            }
            let mut graph = graph_of(&fixture);
            if case == "disputed by its page" {
                for c in &mut graph.curations {
                    if c["id"].as_str().unwrap().ends_with("-8") {
                        c["isApproved"] = json!(false);
                    }
                }
            }
            let (rpc_url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
            let (graph_url, graph) = graph_rpc(graph).await;
            let statement = if case.starts_with("dropped") {
                DROP
            } else {
                REPLACE
            };
            let disputed = case.starts_with("disputed");
            let first = if matches!(
                case,
                "staged" | "disputed by its page" | "dropped during its page read"
            ) {
                // Pinned, with no page read yet; the replacement or the drop
                // comes with the first page, which holds its curation.
                assert_eq!(
                    repair_pages(&pool, &rpc_url, &graph_url, 1, 0).await,
                    Default::default()
                );
                *graph.meanwhile.lock().unwrap() = Some((pool.clone(), vec![statement.into()]));
                repair_pages(&pool, &rpc_url, &graph_url, 1, 1).await
            } else {
                if case == "deferred" {
                    chain.tx_errors.lock().unwrap().insert(97_780_435);
                }
                *chain.meanwhile.lock().unwrap() = Some((pool.clone(), vec![statement.into()]));
                let first = repair(&pool, &rpc_url, &graph_url, 1000).await;
                assert!(
                    chain.meanwhile.lock().unwrap().is_none(),
                    "{case}: replaced"
                );
                first
            };
            // Nothing counted for it either.
            assert_eq!(first.disagreed, 0, "{case}: {first:?}");
            let scan = scan_id(&pool).await;
            let attached: (bool, bool, bool, bool, bool, bool) = sqlx::query_as(
                "SELECT EXISTS (SELECT 1 FROM shop.collection_event_tx WHERE block_number = 97780435 AND log_index = 8), \
                        EXISTS (SELECT 1 FROM shop.curation_disagreement WHERE block_number = 97780435 AND log_index = 8), \
                        EXISTS (SELECT 1 FROM shop.curation_attestation_retry WHERE block_number = 97780435 AND log_index = 8), \
                        EXISTS (SELECT 1 FROM shop.curation_attestation_staged WHERE block_number = 97780435 AND log_index = 8), \
                        EXISTS (SELECT 1 FROM shop.curation_attestation_log WHERE block_number = 97780435 AND log_index = 8), \
                        EXISTS (SELECT 1 FROM shop.curation_attestation_covered WHERE block_number = 97780435 AND log_index = 8)",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            // Staged while still covered, before the confirmation's read: a
            // drop, unlike a replacement, leaves that row, which nothing
            // reads without the coverage.
            let staged_before = case == "dropped during its confirmation";
            assert_eq!(
                attached,
                (false, false, false, staged_before, false, false),
                "{case}: (row, dispute, deferral, staging, kept log, coverage) of the event"
            );
            chain.tx_errors.lock().unwrap().clear();
            let mut attempts = 0;
            loop {
                let settled = if disputed {
                    disagreements(&pool).await == [(97_780_435, 8)]
                } else {
                    counts(&pool).await.rowless == 0
                };
                if settled {
                    break;
                }
                attempts += 1;
                assert!(attempts <= 5, "{case}: unsettled after 5 attempts");
                sqlx::query(a_minute_later).execute(&pool).await.unwrap();
                sqlx::query(
                    "UPDATE shop.curation_attestation_retry \
                     SET retry_after = timezone('UTC', now()) - interval '1 second'",
                )
                .execute(&pool)
                .await
                .unwrap();
                repair(&pool, &rpc_url, &graph_url, 1000).await;
            }
            assert_eq!(scan_id(&pool).await, scan + 1, "{case}: by the next scan");
            if disputed {
                let by: i64 = sqlx::query_scalar(
                    "SELECT scan_id FROM shop.curation_disagreement WHERE block_number = 97780435",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!(by, scan + 1, "{case}: disputed by the next scan");
            } else {
                assert!(disagreements(&pool).await.is_empty(), "{case}");
            }
        }
    }

    /// Within the minute after an attempt found nothing to do, an attempt
    /// reads the repair's row alone: with the staging locked against it, it
    /// still answers at once.
    #[tokio::test]
    async fn a_recent_debt_check_reads_nothing_else() {
        use super::super::curation_attestation::idle_now;
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        sqlx::query("DELETE FROM shop.collection_event")
            .execute(&pool)
            .await
            .unwrap();
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_attestation_staged IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let idle = tokio::time::timeout(Duration::from_millis(500), idle_now(&pool)).await;
        lock.rollback().await.unwrap();
        assert!(matches!(idle, Ok(true)), "{idle:?}");
    }

    /// The pin keeps only a deployment id the subgraph could name (a CID's
    /// letters and digits): one answering an absurd deployment is not
    /// pinned, and the repair backs off.
    #[tokio::test]
    async fn an_absurd_deployment_is_never_pinned() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let mut graph = graph_of(&fixture);
        graph.deployment = format!("Qm/{}", "z".repeat(8192));
        let (graph_url, _) = graph_rpc(graph).await;
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        let (pinned, failures): (bool, i32) = sqlx::query_as(
            "SELECT deployment IS NOT NULL, failures FROM shop.curation_attestation",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((pinned, failures), (false, 1));
    }

    /// A height whose `_meta` answers a null hash (graph-node has) is not
    /// proven: its events are deferred, unknown, with no row and no dispute,
    /// and the negatives are not marked checked; once the hash is answered,
    /// they settle.
    #[tokio::test]
    async fn a_null_height_hash_proves_nothing() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, _, graph_url, graph) = all_negatives(&pool, false).await;
        graph.null_hashes.store(true, Ordering::SeqCst);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 0);
        let state: (bool, i64, i64) = sqlx::query_as(
            "SELECT (SELECT negatives_at IS NULL FROM shop.curation_attestation), \
                    (SELECT count(*) FROM shop.curation_attestation_retry), \
                    (SELECT count(*) FROM shop.curation_disagreement)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (true, 3, 0));
        graph.null_hashes.store(false, Ordering::SeqCst);
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 3);
    }

    /// A subgraph that refuses every height it is asked alone is down (a
    /// gateway outage answers GraphQL errors too), so the repair backs off:
    /// the heights' events wait their own backoff, no dispute is recorded,
    /// and once the subgraph serves them again they settle.
    #[tokio::test]
    async fn a_subgraph_refusing_every_height_backs_the_repair_off() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, _, graph_url, graph) = all_negatives(&pool, false).await;
        graph.refuse_heights.store(true, Ordering::SeqCst);
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 0);
        let state: (i32, bool, i64, i64) = sqlx::query_as(
            "SELECT (SELECT failures FROM shop.curation_attestation), \
                    (SELECT retry_after IS NOT NULL FROM shop.curation_attestation), \
                    (SELECT count(*) FROM shop.curation_attestation_retry), \
                    (SELECT count(*) FROM shop.curation_disagreement)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (1, true, 3, 0));
        graph.refuse_heights.store(false, Ordering::SeqCst);
        for statement in [
            "UPDATE shop.curation_attestation SET retry_after = NULL",
            "UPDATE shop.curation_attestation_retry SET retry_after = timezone('UTC', now()) - interval '1 second'",
        ] {
            sqlx::query(statement).execute(&pool).await.unwrap();
        }
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 3);
    }

    /// An attempt that fails on its own first reads, before it sees the
    /// walk or the scan, backs the repair off all the same (without counting
    /// a failure toward a new pin), so a persistent error is not retried on
    /// every gate attempt.
    #[tokio::test]
    async fn a_failure_before_anything_is_seen_backs_off() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        sqlx::query("ALTER TABLE shop.collection_event_tx RENAME TO event_tx_away")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        sqlx::query("ALTER TABLE shop.event_tx_away RENAME TO collection_event_tx")
            .execute(&pool)
            .await
            .unwrap();
        let (backed_off, failures): (bool, i32) = sqlx::query_as(
            "SELECT retry_after > timezone('UTC', now()), failures FROM shop.curation_attestation",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((backed_off, failures), (true, 0));
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
    }

    /// The fixture's three events as negatives: the subgraph has no
    /// curation and proves both heights, and every transaction calls no
    /// committee function. With `distinct`, the second event of block
    /// 97,732,792 sits in a transaction of its own, at index 4.
    async fn all_negatives(
        pool: &PgPool,
        distinct: bool,
    ) -> (String, Arc<CurationChain>, String, Arc<GraphChain>) {
        let fixture = curation_fixture();
        pre_upgrade(pool, &fixture).await;
        let mut logs = curation_logs_of(&fixture);
        let mut txs = fixture["transactions"].clone();
        let mut graph = graph_of(&fixture);
        graph.curations.clear();
        for log in &mut logs {
            let block = hex_field(log, "blockNumber").unwrap();
            if ![97_732_792, 97_780_435].contains(&block) {
                continue;
            }
            graph
                .hashes
                .insert(block, log["blockHash"].as_str().unwrap().to_string());
            let hash = log["transactionHash"].as_str().unwrap().to_string();
            txs[&hash]["input"] = json!("0xa9059cbb");
            if distinct && block == 97_732_792 && hex_field(log, "logIndex") == Some(10) {
                let other = format!("0x{:064x}", 991);
                txs[&other] = txs[&hash].clone();
                log["transactionHash"] = json!(other);
                log["transactionIndex"] = json!("0x4");
            }
        }
        let (rpc_url, chain) = curation_rpc(txs, logs).await;
        let (graph_url, graph) = graph_rpc(graph).await;
        (rpc_url, chain, graph_url, graph)
    }

    /// Two negatives of one block in two transactions, on an endpoint
    /// without batches whose refused array takes as long as a request
    /// (170 ms against a 200 ms cap, a 320 ms window): a send is no wider
    /// than the round, so at one block a round each request goes plain and
    /// alone, every attempt completes one, and all three negatives settle.
    #[tokio::test]
    async fn one_blocks_negative_transactions_go_one_by_one() {
        use std::{sync::atomic::Ordering, time::Duration};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, chain, graph_url, _) = all_negatives(&pool, true).await;
        chain.batchless.store(true, Ordering::SeqCst);
        chain.refusal_delay.store(170, Ordering::SeqCst);
        chain.delay_ms.store(170, Ordering::SeqCst);
        let (mut attempts, mut negatives) = (0, 0);
        while counts(&pool).await.rowless > 0 {
            attempts += 1;
            assert!(attempts <= 14, "unfinished after 14 attempts");
            negatives += on_replies(
                &[&chain.due],
                repair_within(
                    &pool,
                    &rpc_url,
                    &graph_url,
                    1000,
                    usize::MAX,
                    Duration::from_millis(400),
                ),
            )
            .await
            .negatives;
        }
        assert_eq!(negatives, 3);
        let sends = chain.sends.load(Ordering::SeqCst);
        assert!(sends <= 2 * attempts, "{sends} RPCs in {attempts} attempts");
    }

    /// A subgraph that refuses one negative's height (GraphQL errors for
    /// any query naming it) proves no height of that query: the round is
    /// halved until the refused height is asked alone, and only its events
    /// wait their own backoff, unproven and undisputed, while the other
    /// height's negative settles and the repair itself never backs off.
    /// Once the height is served and its events due, they settle too.
    #[tokio::test]
    async fn a_refused_height_holds_back_no_other_negative() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, _, graph_url, graph) = all_negatives(&pool, false).await;
        graph.refuse_height.store(97_732_792, Ordering::SeqCst);
        for _ in 0..3 {
            repair(&pool, &rpc_url, &graph_url, 1000).await;
        }
        let state: (i64, i64, i64, i32, bool) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM shop.collection_event_tx WHERE block_number = 97780435 AND resolved), \
                    (SELECT count(*) FROM shop.curation_attestation_retry WHERE block_number = 97732792), \
                    (SELECT count(*) FROM shop.curation_disagreement), \
                    (SELECT failures FROM shop.curation_attestation), \
                    (SELECT retry_after IS NULL FROM shop.curation_attestation)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (1, 2, 0, 0, true));
        assert_eq!(counts(&pool).await.rowless, 2);
        graph.refuse_height.store(0, Ordering::SeqCst);
        sqlx::query(
            "UPDATE shop.curation_attestation_retry \
             SET retry_after = timezone('UTC', now()) - interval '1 second'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 2);
        assert_eq!(counts(&pool).await.rowless, 0);
    }

    /// A repair budget at which an attempt completes exactly one call that
    /// takes [`ONE_CALL`]: its calls stop at four fifths of the budget,
    /// 1.6 s, which two calls (1.64 s) always overrun, and each call may
    /// wait half of it, 1 s. A slow runner thus has 180 ms per call before
    /// the call counts as stalled (a late subgraph read backs the whole
    /// repair off, a late request defers its events), and about 780 ms for
    /// the attempt's own statements before its call no longer fits. Fourteen
    /// attempts take 28 s at most, short of the 30 s an event a failed read
    /// deferred waits, so no deferred event comes due within one test.
    const ONE_CALL_BUDGET: std::time::Duration = std::time::Duration::from_millis(2_000);
    const ONE_CALL: std::time::Duration = std::time::Duration::from_millis(820);

    /// The same refusal at one call an attempt ([`ONE_CALL`] per subgraph
    /// read and per request, at [`ONE_CALL_BUDGET`]): the halved round is
    /// kept with the refusal, so the next attempt asks fewer heights, and
    /// the healthy negative settles within a bounded number of attempts.
    #[tokio::test]
    async fn a_refused_height_is_set_aside_at_one_call_an_attempt() {
        use std::sync::atomic::Ordering;
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let (rpc_url, chain, graph_url, graph) = all_negatives(&pool, false).await;
        let call = u64::try_from(ONE_CALL.as_millis()).unwrap();
        graph.refuse_height.store(97_732_792, Ordering::SeqCst);
        graph.read_delay.store(call, Ordering::SeqCst);
        chain.delay_ms.store(call, Ordering::SeqCst);
        let (mut attempts, mut negatives) = (0, 0);
        while negatives == 0 {
            attempts += 1;
            assert!(
                attempts <= 14,
                "the healthy negative unsettled after 14 attempts"
            );
            negatives += repair_within(
                &pool,
                &rpc_url,
                &graph_url,
                1000,
                usize::MAX,
                ONE_CALL_BUDGET,
            )
            .await
            .negatives;
        }
        assert_eq!(negatives, 1);
        assert!(disagreements(&pool).await.is_empty());
    }

    /// Kept log evidence holds for the version of its event it was checked
    /// against only. An event replaced (another payload) while its log is
    /// read, with its transaction failing, keeps nothing; one changed in
    /// place after its evidence was kept is no longer the version the scan
    /// covers, so the scan settles nothing on it, and the next scan, pinned
    /// for it, starts with no evidence kept (here, with its log unreadable
    /// at first). Either way the next scan reads the log again, which
    /// contradicts the new payload: a disagreement, and no row.
    #[tokio::test]
    async fn kept_log_evidence_holds_for_its_event_version_only() {
        const REPLACE: &str = "WITH old AS (DELETE FROM shop.collection_event \
                                            WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8 RETURNING *) \
                               INSERT INTO shop.collection_event \
                               SELECT (jsonb_populate_record(NULL::shop.collection_event, \
                                       to_jsonb(old) || jsonb_build_object('metadata', 'replacement payload'))).* FROM old";
        const CHANGE: &str = "UPDATE shop.collection_event SET metadata = 'replacement payload' \
                              WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        const DUE: &str = "UPDATE shop.curation_attestation_retry \
                           SET retry_after = timezone('UTC', now()) - interval '1 second'";
        for case in [
            "replaced while its log is read",
            "changed after its log was kept",
        ] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            let (rpc_url, chain, graph_url, _) = all_negatives(&pool, false).await;
            assert_eq!(repair(&pool, &rpc_url, &graph_url, 1000).await.negatives, 3);
            for statement in [
                "DELETE FROM shop.collection_event_tx WHERE block_number = 97780435 AND log_index = 8",
                "UPDATE shop.curation_attestation SET negatives_at = NULL",
            ] {
                sqlx::query(statement).execute(&pool).await.unwrap();
            }
            if case == "replaced while its log is read" {
                *chain.meanwhile.lock().unwrap() = Some((pool.clone(), vec![REPLACE.into()]));
            }
            chain.tx_errors.lock().unwrap().insert(97_780_435);
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            let kept: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM shop.curation_attestation_log WHERE block_number = 97780435",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                kept,
                i64::from(case == "changed after its log was kept"),
                "{case}"
            );
            chain.tx_errors.lock().unwrap().clear();
            if case == "changed after its log was kept" {
                sqlx::query(CHANGE).execute(&pool).await.unwrap();
                chain.poison.lock().unwrap().insert(97_780_435);
            }
            let scan = scan_id(&pool).await;
            sqlx::query(DUE).execute(&pool).await.unwrap();
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(
                (done.confirmed, done.negatives, done.disagreed),
                (0, 0, 0),
                "{case}: settled on the scan that did not cover it: {done:?}"
            );
            if case == "changed after its log was kept" {
                let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
                assert_eq!(
                    (done.confirmed, done.negatives, done.disagreed),
                    (0, 0, 0),
                    "{case}: {done:?}"
                );
                assert_eq!(scan_id(&pool).await, scan + 1, "{case}");
                let kept: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM shop.curation_attestation_log WHERE block_number = 97780435",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert_eq!(kept, 0, "{case}: stale evidence kept");
                chain.poison.lock().unwrap().clear();
                sqlx::query(DUE).execute(&pool).await.unwrap();
            }
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!((done.negatives, done.disagreed), (0, 1), "{case}: {done:?}");
            assert_eq!(disagreements(&pool).await, vec![(97_780_435, 8)], "{case}");
            assert!(
                reasons(&pool).await[0].starts_with("contradicts: the chain's log"),
                "{case}"
            );
            assert_eq!(counts(&pool).await.rowless, 1, "{case}");
            assert_eq!(scan_id(&pool).await, scan + 1, "{case}");
        }
    }

    /// Kept evidence names the transaction its log gave; for an attested
    /// event it is used only while that is the attested one. Evidence of
    /// another hash is ignored, the log read again, and the event confirmed
    /// in the same attempt.
    #[tokio::test]
    async fn kept_evidence_of_another_hash_is_not_used() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        assert_eq!(
            repair_pages(&pool, &rpc_url, &graph_url, 1, 5).await.pages,
            5
        );
        keep_evidence(
            &pool,
            97_732_792,
            9,
            &fixture_hash(&fixture, "0x3c860d157e"),
            3,
        )
        .await;
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!(done.confirmed, 3, "{done:?}");
        assert!(disagreements(&pool).await.is_empty());
    }

    /// An endpoint that answers none of an array and then answers a plain
    /// request refuses arrays: the rest of the process sends it plain
    /// requests only, so the refusal costs one round trip. Here the logs'
    /// array is refused once (an empty answer, or a JSON-RPC error), and the
    /// transactions go plain at once. An endpoint that answers part of an
    /// array is not taken for one.
    #[tokio::test]
    async fn an_endpoint_that_refuses_an_array_gets_plain_requests() {
        use std::sync::atomic::Ordering;
        let fixture = curation_fixture();
        for case in ["refused", "refused with an error", "answered in part"] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            match case {
                "refused" => chain.batchless.store(true, Ordering::SeqCst),
                "refused with an error" => chain.batch_error.store(true, Ordering::SeqCst),
                _ => chain.batch_answers.store(1, Ordering::SeqCst),
            }
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(done.confirmed, 3, "{case}: {done:?}");
            assert_eq!(
                chain.arrays.load(Ordering::SeqCst),
                if case == "answered in part" { 2 } else { 1 },
                "{case}"
            );
        }
    }

    /// An attempt another worker superseded leaves its successor's
    /// scheduling state alone: refused at a pin read after a rewind and a
    /// successor's scan (its search mark, failures and backoff untouched);
    /// failing at a pin read after a successor's scan on the same walk (no
    /// failure counted); answered at a pin read after a successor pinned on
    /// the same walk (no new pin over it); and refused after a rewind alone
    /// (no search mark for a walk that is gone).
    #[tokio::test]
    async fn a_superseded_attempt_leaves_its_successors_schedule_alone() {
        use std::sync::atomic::Ordering;
        let fixture = curation_fixture();
        let unserved = format!("0x{:064x}", 999);
        let pinned = format!(
            "INSERT INTO shop.curation_attestation \
                 (network, scan_id, walk_owner, walk_epoch, deployment, block_number, block_hash, failures, retry_after) \
             SELECT 'matic', 99, c.owner_generation, coalesce(w.epoch, 0), 'QmSuccessor', {}, '{}', 2, \
                    timezone('UTC', now()) + interval '1 minute' \
             FROM shop.chain_cursor c LEFT JOIN shop.collection_walk w ON w.network = c.network \
             WHERE c.indexer = 'collections' AND c.network = 'matic'",
            PIN.0, PIN.1
        );
        // The repair's row: scan id, deployment, search mark, failures, backed off.
        type Schedule = (i64, Option<String>, Option<i64>, i32, bool);
        for case in ["refused", "failed", "pinned", "rewound"] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let mut graph = graph_of(&fixture);
            if matches!(case, "refused" | "rewound") {
                graph.at = (PIN.0, unserved.clone());
            }
            let (graph_url, graph) = graph_rpc(graph).await;
            match case {
                "refused" => *graph.before_refusal.lock().unwrap() = Some(pool.clone()),
                "failed" => {
                    graph.fail.store(true, Ordering::SeqCst);
                    *graph.meanwhile.lock().unwrap() = Some((pool.clone(), vec![SUCCESSOR.into()]));
                }
                "pinned" => {
                    *graph.meanwhile.lock().unwrap() = Some((pool.clone(), vec![pinned.clone()]));
                }
                _ => {
                    *graph.meanwhile.lock().unwrap() =
                        Some((pool.clone(), vec![RAISE_EPOCH.into()]))
                }
            }
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(done, Default::default(), "{case}");
            let row: Option<Schedule> = sqlx::query_as(
                "SELECT scan_id, deployment, pin_below, failures, retry_after IS NOT NULL \
                 FROM shop.curation_attestation WHERE network = 'matic'",
            )
            .fetch_optional(&pool)
            .await
            .unwrap();
            let successor = match case {
                "pinned" => Some((99, Some("QmSuccessor".to_string()), None, 2, true)),
                "rewound" => None,
                _ => Some((99, None, None, 2, true)),
            };
            assert_eq!(row, successor, "{case}");
        }
    }

    /// Kept log evidence serves only the candidate it was checked against.
    /// Here its event changes to a payload no log attests before the
    /// attempt reads it, is restored while the attempt waits on the walk
    /// (so the stored event matches the evidence again when it is read),
    /// and changes again before the transaction is answered: the candidate
    /// the attempt consumes is the changed one, so the evidence does not
    /// serve it, the log is read again, and nothing is published for the
    /// unattested payload. For an attested event and for a negative alike.
    #[tokio::test]
    async fn kept_evidence_serves_only_the_candidate_it_was_checked_against() {
        use std::time::Duration;
        const UNATTESTED: &str = "UPDATE shop.collection_event SET metadata = 'unattested' \
                                  WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8";
        for case in ["attested", "negative"] {
            let Some(pool) = crate::db::scratch::isolated_pool(5).await else {
                return;
            };
            let (rpc_url, chain, graph_url) = if case == "attested" {
                let fixture = curation_fixture();
                pre_upgrade(&pool, &fixture).await;
                let (rpc_url, chain) =
                    curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
                let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
                (rpc_url, chain, graph_url)
            } else {
                let (rpc_url, chain, graph_url, _) = all_negatives(&pool, false).await;
                (rpc_url, chain, graph_url)
            };
            let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
            assert_eq!(done.confirmed + done.negatives, 3, "{case}: {done:?}");
            for statement in [
                "DELETE FROM shop.collection_event_tx WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
                "UPDATE shop.curation_attestation SET negatives_at = NULL",
            ] {
                sqlx::query(statement).execute(&pool).await.unwrap();
            }
            chain.tx_errors.lock().unwrap().insert(97_780_435);
            repair(&pool, &rpc_url, &graph_url, 1000).await;
            let kept: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM shop.curation_attestation_log WHERE block_number = 97780435 AND log_index = 8",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(kept, 1, "{case}");
            chain.tx_errors.lock().unwrap().clear();
            sqlx::query(
                "UPDATE shop.curation_attestation_retry SET retry_after = timezone('UTC', now())",
            )
            .execute(&pool)
            .await
            .unwrap();
            let checked: Option<String> = sqlx::query_scalar(
                "SELECT metadata FROM shop.collection_event \
                 WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            sqlx::query(UNATTESTED).execute(&pool).await.unwrap();
            let mut barrier = pool.begin().await.unwrap();
            sqlx::query("LOCK TABLE shop.collection_walk IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *barrier)
                .await
                .unwrap();
            let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *barrier)
                .await
                .unwrap();
            let worker = {
                let (pool, rpc_url, graph_url) = (pool.clone(), rpc_url.clone(), graph_url.clone());
                tokio::spawn(async move { repair(&pool, &rpc_url, &graph_url, 1000).await })
            };
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let waits: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM pg_locks \
                         WHERE relation = 'shop.collection_walk'::regclass AND NOT granted \
                           AND $1 = ANY (pg_blocking_pids(pid)))",
                    )
                    .bind(holder)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                    if waits {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the attempt reads its candidates, then waits on the walk");
            sqlx::query(
                "UPDATE shop.collection_event SET metadata = $1 \
                 WHERE network = 'matic' AND block_number = 97780435 AND log_index = 8",
            )
            .bind(&checked)
            .execute(&mut *barrier)
            .await
            .unwrap();
            *chain.before_tx.lock().unwrap() = Some(pool.clone());
            barrier.commit().await.unwrap();
            worker.await.unwrap();
            let published: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM shop.collection_event_tx x \
                                JOIN shop.collection_event e USING (network, block_number, log_index) \
                                WHERE x.resolved AND e.block_number = 97780435 AND e.log_index = 8 \
                                  AND e.metadata = 'unattested')",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert!(!published, "{case}: published for the unattested payload");
        }
    }

    /// An endpoint that refused an array and answers a plain request in a
    /// later call (the plain request after the refusal cut by the deadline)
    /// refuses arrays all the same: the next group goes plain. An array
    /// answered in between, or a plain request that fails (the endpoint down,
    /// not refusing), clears the pending refusal, and a plain answer after it
    /// has expired (two seconds in tests) promotes nothing. An array that
    /// fails (a 502) is no refusal at all, whatever plain answers follow.
    ///
    /// Every reply comes at once on a paused clock, which moves only when the
    /// first call's plain request is held: no runner is slow enough to turn a
    /// refusal or an answer into a cut. The window is shorter than the cap, so
    /// the held request is cut by the deadline, as an attempt's last call is.
    /// A refusal stays pending on the same clock, so the late case moves it
    /// past those two seconds and no bound is left in real time.
    #[tokio::test]
    async fn a_refused_array_is_remembered_across_attempts() {
        use std::sync::atomic::Ordering;
        use tokio::time::{Duration, Instant};
        type Watchdog = tokio::task::JoinHandle<Result<(), std::sync::mpsc::RecvTimeoutError>>;
        /// `call`, moving the clock a tick past `window` whenever the endpoint
        /// holds a request, so that the call's deadline cuts it. Timers fire on
        /// whole milliseconds, rounded up: the extra tick reaches the deadline.
        async fn advanced_past_held<T>(
            held: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
            watchdog: &mut Watchdog,
            window: Duration,
            call: impl std::future::Future<Output = T>,
        ) -> T {
            tokio::pin!(call);
            loop {
                tokio::select! {
                    out = &mut call => return out,
                    Some(()) = held.recv() => {
                        tokio::time::advance(window + Duration::from_millis(1)).await;
                    }
                    _ = &mut *watchdog => panic!("a held request was never cut"),
                }
            }
        }
        let fixture = curation_fixture();
        let requests = [
            (
                "eth_getTransactionByBlockNumberAndIndex",
                json!(["0x5d348b8", "0x3"]),
            ),
            (
                "eth_getTransactionByBlockNumberAndIndex",
                json!(["0x5d402d3", "0x0"]),
            ),
        ];
        // The two requests' blocks, 0x5d348b8 and 0x5d402d3.
        let blocks = [97_732_792, 97_780_435];
        let (cap, window) = (Duration::from_millis(400), Duration::from_millis(320));
        let deadline = || (Instant::now() + window).into_std();
        // A blocking task in flight keeps Tokio from moving the paused clock
        // while a loopback request does real I/O: only a held request moves it.
        let (release, guard) = std::sync::mpsc::channel::<()>();
        let mut watchdog: Watchdog = tokio::task::spawn_blocking(move || {
            guard.recv_timeout(std::time::Duration::from_secs(60))
        });
        tokio::time::pause();
        for case in [
            "refused, then answered plainly",
            "refused, then an array answered",
            "refused, then a plain request failed",
            "refused, then answered plainly too late",
            "an array failed, then answered plainly",
        ] {
            let (url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let (announce, mut held) = tokio::sync::mpsc::unbounded_channel();
            *chain.held_stall.lock().unwrap() = Some(announce);
            if case == "an array failed, then answered plainly" {
                chain.arrays_fail.store(true, Ordering::SeqCst);
            } else {
                chain.batchless.store(true, Ordering::SeqCst);
            }
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            chain.tx_stalled.lock().unwrap().extend(blocks);
            let first = advanced_past_held(
                &mut held,
                &mut watchdog,
                window,
                curation_envelopes(&rpc, &requests, deadline(), cap),
            )
            .await;
            chain.tx_stalled.lock().unwrap().clear();
            if case == "an array failed, then answered plainly" {
                chain.arrays_fail.store(false, Ordering::SeqCst);
            } else {
                assert!(first.iter().all(|r| matches!(r, Reply::Untried)), "{case}");
            }
            if case == "refused, then answered plainly too late" {
                tokio::time::advance(REFUSAL_PENDING_FOR + Duration::from_millis(100)).await;
                chain.batchless.store(false, Ordering::SeqCst);
            }
            if case == "refused, then an array answered" {
                chain.batchless.store(false, Ordering::SeqCst);
                let answered = curation_envelopes(&rpc, &requests, deadline(), cap).await;
                assert!(
                    answered.iter().all(|r| matches!(r, Reply::Answer(_))),
                    "{case}"
                );
            }
            if case == "refused, then a plain request failed" {
                chain.down.store(true, Ordering::SeqCst);
                let failed = curation_envelopes(&rpc, &requests[..1], deadline(), cap).await;
                assert!(matches!(failed[0], Reply::Failed), "{case}");
                chain.down.store(false, Ordering::SeqCst);
                chain.batchless.store(false, Ordering::SeqCst);
            }
            let single = curation_envelopes(&rpc, &requests[..1], deadline(), cap).await;
            assert!(matches!(single[0], Reply::Answer(_)), "{case}");
            let arrays = chain.arrays.load(Ordering::SeqCst);
            curation_envelopes(&rpc, &requests, deadline(), cap).await;
            let sent = chain.arrays.load(Ordering::SeqCst) - arrays;
            assert_eq!(
                sent,
                usize::from(case != "refused, then answered plainly"),
                "{case}"
            );
        }
        tokio::time::resume();
        drop(release);
        assert!(matches!(
            watchdog.await.unwrap(),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    /// An attempt that finds nothing owed skips the debt check for a minute,
    /// then checks it again up to the finalized height of that moment. Debt
    /// that finality newly covers, and events the walk stored without their
    /// rows (a log without a usable hash), wait at most that minute: the next
    /// attempt repairs all three.
    #[tokio::test]
    async fn nothing_owed_is_checked_again_within_a_minute() {
        use super::super::curation_attestation::idle_now;
        use std::time::Duration;
        let fixture = curation_fixture();
        for case in ["finality reaches it", "stored without rows"] {
            let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
                return;
            };
            pre_upgrade(&pool, &fixture).await;
            let (rpc_url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
            let finalized: u64 = match case {
                "finality reaches it" => 97_000_000,
                _ => {
                    sqlx::query("DELETE FROM shop.collection_event")
                        .execute(&pool)
                        .await
                        .unwrap();
                    FINALIZED
                }
            };
            let index = crate::chain_index::ChainIndex::new(
                crate::http::Outbound::for_tests(),
                crate::chain_index::IndexSettings::for_tests(),
            );
            index.allow_loopback_for_tests();
            let http = crate::http::Outbound::for_tests();
            super::super::curation_attestation::attest_within(
                &pool,
                &Rpc::at(&http, &rpc_url),
                Some(super::super::curation_attestation::Graph {
                    index: &index,
                    url: &graph_url,
                }),
                finalized,
                Duration::from_secs(5),
                1000,
                usize::MAX,
            )
            .await
            .unwrap();
            if case == "stored without rows" {
                let hashless: Vec<_> = curation_rows(&fixture)
                    .into_iter()
                    .map(|r| CollectionEvent { tx_hash: None, ..r })
                    .collect();
                let mut conn = pool.acquire().await.unwrap();
                insert_events(&mut conn, ChainNet::Matic, &hashless)
                    .await
                    .unwrap();
            }
            assert_eq!(counts(&pool).await.rowless, 3, "{case}");
            assert!(idle_now(&pool).await, "{case}: within the minute");
            sqlx::query(
                "UPDATE shop.curation_attestation \
                 SET debt_checked_at = debt_checked_at - interval '61 seconds'",
            )
            .execute(&pool)
            .await
            .unwrap();
            assert!(!idle_now(&pool).await, "{case}: a minute later");
            assert_eq!(
                repair(&pool, &rpc_url, &graph_url, 1000).await.confirmed,
                3,
                "{case}"
            );
        }
    }

    /// After a handover (the epoch raised) and a minute past the last
    /// "nothing owed", the new walk's own scan settles what was owed. The
    /// next attempt finds only a dispute left on the walk as it stands and
    /// records it, so the one after answers at once with the events table
    /// locked.
    #[tokio::test]
    async fn a_quiet_scan_after_a_handover_is_idle() {
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        sqlx::query("DELETE FROM shop.collection_event")
            .execute(&pool)
            .await
            .unwrap();
        let mut txs = fixture["transactions"].clone();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        txs[&later]["input"] = json!(format!("0x81c9308e{}", "00".repeat(32)));
        txs[&later]["from"] = json!(format!("0x{:040x}", 0xbad));
        let (rpc_url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        repair(&pool, &rpc_url, &graph_url, 1000).await;
        sqlx::query(RAISE_EPOCH).execute(&pool).await.unwrap();
        let hashless: Vec<_> = curation_rows(&fixture)
            .into_iter()
            .map(|r| CollectionEvent { tx_hash: None, ..r })
            .collect();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &hashless)
            .await
            .unwrap();
        drop(conn);
        sqlx::query(
            "UPDATE shop.curation_attestation SET debt_checked_at = debt_checked_at - interval '61 seconds'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let done = repair(&pool, &rpc_url, &graph_url, 1000).await;
        assert_eq!((done.confirmed, done.disagreed), (2, 1), "{done:?}");
        // The next attempt finds only the dispute left, and records it.
        assert_eq!(
            repair(&pool, &rpc_url, &graph_url, 1000).await,
            Default::default()
        );
        let mut lock = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let started = Instant::now();
        repair_within(
            &pool,
            &rpc_url,
            &graph_url,
            1000,
            usize::MAX,
            Duration::from_secs(1),
        )
        .await;
        let took = started.elapsed();
        lock.rollback().await.unwrap();
        assert!(took < Duration::from_millis(500), "{took:?}");
    }

    /// The status cache is per database server and name, and a read is
    /// bounded in wall time, the wait for a connection included: a pool for
    /// the same database name on another server gets its own (unknown)
    /// counts, and while one database's read waits on a pool with no free
    /// connection, another database's cached status answers at once and the
    /// waiting read answers null counts within its two seconds.
    #[tokio::test]
    async fn status_reads_are_per_database_and_bounded_in_wall_time() {
        use super::super::curation_attestation::{read_status, status};
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(status(&pool).await["rowless"], json!(3));
        let elsewhere = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(
            pool.connect_options()
                .as_ref()
                .clone()
                .host("127.0.0.1")
                .port(1),
        );
        elsewhere.close().await;
        assert!(read_status(&elsewhere).await["rowless"].is_null());
        assert!(
            status(&elsewhere).await["rowless"].is_null(),
            "another server's database of the same name got the first one's counts"
        );
        let socket = sqlx::postgres::PgPoolOptions::new().connect_lazy_with(
            pool.connect_options()
                .as_ref()
                .clone()
                .socket("/tmp/another-postgresql-server"),
        );
        socket.close().await;
        assert!(
            status(&socket).await["rowless"].is_null(),
            "another socket's database of the same name got the first one's counts"
        );

        let Some(blocked) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let Some(healthy) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let warm = status(&healthy).await;
        let held = blocked.acquire().await.unwrap();
        let mut waiting = Box::pin(status(&blocked));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut waiting)
                .await
                .is_err()
        );
        let hit = tokio::time::timeout(Duration::from_millis(400), status(&healthy)).await;
        let bounded = tokio::time::timeout(Duration::from_secs(3), &mut waiting).await;
        drop(held);
        assert_eq!(hit.ok(), Some(warm), "another database's cached status");
        assert!(
            bounded.is_ok_and(|status| status["rowless"].is_null()),
            "the waiting read answers null counts within its two seconds"
        );

        // On a node with no summary, a failed read of the history (here,
        // its events table locked past the two seconds) serves briefly (a
        // second in tests), not for the whole thirty seconds.
        let Some(stalled) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        pre_upgrade(&stalled, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&stalled)
        .await
        .unwrap();
        let mut held = stalled.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *held)
            .await
            .unwrap();
        assert!(status(&stalled).await["rowless"].is_null());
        held.rollback().await.unwrap();
        assert!(
            status(&stalled).await["rowless"].is_null(),
            "served as read"
        );
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        assert_eq!(status(&stalled).await["rowless"], json!(3));
    }

    /// An attempt whose first reads fail backs off only the scan it began
    /// on. Here it read no scan, waited on its first candidates read, and
    /// meanwhile another worker raised the epoch and installed scan 99: its
    /// failure then leaves scan 99 with no failure and no backoff.
    #[tokio::test]
    async fn an_early_failure_spares_a_successors_scan() {
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(5).await else {
            return;
        };
        let fixture = curation_fixture();
        pre_upgrade(&pool, &fixture).await;
        let (rpc_url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let (graph_url, _) = graph_rpc(graph_of(&fixture)).await;
        // The events' reads wait on a lock, then fail.
        for statement in [
            "ALTER TABLE shop.collection_event RENAME TO events_behind",
            "CREATE FUNCTION shop.events_fault() RETURNS boolean VOLATILE LANGUAGE plpgsql AS $$ \
             BEGIN PERFORM pg_advisory_xact_lock(901414); RAISE EXCEPTION 'injected read error'; END $$",
            "CREATE VIEW shop.collection_event AS SELECT * FROM shop.events_behind WHERE shop.events_fault()",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&pool)
                .await
                .unwrap();
        }
        let mut successor = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(901414)")
            .execute(&mut *successor)
            .await
            .unwrap();
        let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *successor)
            .await
            .unwrap();
        let worker = {
            let (pool, rpc_url, graph_url) = (pool.clone(), rpc_url.clone(), graph_url.clone());
            tokio::spawn(async move { repair(&pool, &rpc_url, &graph_url, 1000).await })
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let waits: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                                    AND $1 = ANY (pg_blocking_pids(pid)))",
                )
                .bind(holder)
                .fetch_one(&pool)
                .await
                .unwrap();
                if waits {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the attempt waits on its first candidates read");
        sqlx::query(RAISE_EPOCH)
            .execute(&mut *successor)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO shop.curation_attestation \
                 (network, scan_id, walk_owner, walk_epoch, deployment, block_number, block_hash) \
             SELECT 'matic', 99, c.owner_generation, w.epoch, 'QmSuccessor', $1, $2 \
             FROM shop.chain_cursor c JOIN shop.collection_walk w ON w.network = c.network \
             WHERE c.indexer = 'collections' AND c.network = 'matic'",
        )
        .bind(PIN.0)
        .bind(PIN.1)
        .execute(&mut *successor)
        .await
        .unwrap();
        successor.commit().await.unwrap();
        worker.await.unwrap();
        let state: (i64, i32, bool) = sqlx::query_as(
            "SELECT scan_id, failures, retry_after IS NOT NULL FROM shop.curation_attestation",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, (99, 0, false));
    }

    /// A row's settlement: resolved, curator, strict, reason, attempts.
    type Settlement = (bool, Option<String>, bool, Option<String>, i32);

    async fn settlement_of(pool: &PgPool, block: i64, log_index: i32) -> Settlement {
        sqlx::query_as(
            "SELECT resolved, curator, strict, reason, attempts FROM shop.collection_event_tx \
             WHERE network = 'matic' AND block_number = $1 AND log_index = $2",
        )
        .bind(block)
        .bind(log_index)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    fn unsettled(reason: &str, attempts: i32) -> Settlement {
        (false, None, false, Some(reason.to_string()), attempts)
    }

    /// The curation fixture's events stored, each row resolved with a NULL
    /// curator before the strict rule, at its transaction's position.
    async fn legacy_curations(pool: &PgPool, fixture: &Value) {
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(fixture))
            .await
            .unwrap();
        let (hashes, indexes): (Vec<String>, Vec<i32>) = fixture["transactions"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(h, t)| (h.clone(), t["transactionIndex"].as_i64().unwrap() as i32))
            .unzip();
        sqlx::query(
            "UPDATE shop.collection_event_tx x SET resolved = true, curator = NULL, strict = false, \
                 reason = NULL, attempts = 0, retry_after = NULL, tx_index = u.t \
             FROM UNNEST($1::text[], $2::int[]) AS u(h, t) WHERE x.tx_hash = u.h",
        )
        .bind(&hashes)
        .bind(&indexes)
        .execute(&mut *conn)
        .await
        .unwrap();
    }

    async fn repair_counts_now(pool: &PgPool) -> curations::RepairCounts {
        let mut conn = pool.acquire().await.unwrap();
        curations::repair_counts(&mut conn, 137, 97_895_000)
            .await
            .unwrap()
    }

    /// An answer that is not well-formed (a sender that is no address) is a
    /// failed read: the event stays unresolved, its collection unknown, and
    /// it is deferred with its reason. A later well-formed answer resolves it.
    #[tokio::test]
    async fn a_malformed_answer_is_a_failed_read() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut txs = fixture["transactions"].clone();
        txs[&later]["from"] = json!("0xnot-an-address");
        let (url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            4
        );
        assert_eq!(
            settlement_of(&pool, 97_780_435, 8).await,
            unsettled("malformed", 1)
        );
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);

        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        retry_now(&pool).await;
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            1
        );
        let (resolved, curator, strict, reason, _) = settlement_of(&pool, 97_780_435, 8).await;
        assert!(resolved && curator.is_some() && strict && reason.is_none());
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
    }

    /// A committee call the rule names no curator for leaves its event, and
    /// the transaction's other event read in another chunk, unresolved and
    /// counted: no curator is ever read as none. It waits on its backoff,
    /// not read again before it.
    #[tokio::test]
    async fn an_undecodable_committee_call_leaves_its_events_unresolved() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let shared = fixture_hash(&fixture, "0xeb17cbedea");
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut txs = fixture["transactions"].clone();
        txs[&shared]["input"] = json!("0x0c53c51c00");
        let (url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // One event per chunk: the other event of the transaction is outside
        // the chunk that reads it.
        assert_eq!(
            resolve_curators_within(&pool, &rpc, TXS_PER_GATE, 1, CURATION_BUDGET)
                .await
                .unwrap(),
            3
        );
        for log in [9, 10] {
            assert_eq!(
                settlement_of(&pool, 97_732_792, log).await,
                unsettled("undecodable", 1),
                "log {log}"
            );
        }
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        assert_eq!(
            resolve_curators_within(&pool, &rpc, TXS_PER_GATE, 1, CURATION_BUDGET)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            settlement_of(&pool, 97_732_792, 9).await.4,
            1,
            "not read again yet"
        );
        let mut conn = pool.acquire().await.unwrap();
        let status = curation_settlement(&mut conn, None).await.unwrap();
        assert_eq!(status["reasons"]["undecodable"], 2, "{status}");
        assert_eq!(status["reasons"]["rpc"], 0, "{status}");
    }

    /// The control: a well-formed transaction that calls no committee
    /// function resolves its events with no curator, the one outside the
    /// chunk too, all marked strict, as a curator's are.
    #[tokio::test]
    async fn a_call_of_no_committee_function_resolves_with_no_curator() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let shared = fixture_hash(&fixture, "0xeb17cbedea");
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut txs = fixture["transactions"].clone();
        txs[&shared]["input"] = json!(format!("0xa9059cbb{}", "00".repeat(64)));
        let (url, _) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        assert_eq!(
            resolve_curators_within(&pool, &rpc, TXS_PER_GATE, 1, CURATION_BUDGET)
                .await
                .unwrap(),
            5
        );
        for log in [9, 10] {
            assert_eq!(
                settlement_of(&pool, 97_732_792, log).await,
                (true, None, true, None, 0),
                "log {log}"
            );
        }
        let (resolved, curator, strict, reason, _) = settlement_of(&pool, 97_780_435, 8).await;
        assert!(resolved && curator.is_some() && strict && reason.is_none());
        assert!(repair_counts_now(&pool).await.complete());
    }

    /// Rows resolved with a NULL curator before the strict rule read as
    /// unknown until checked again by their stored position: one that calls
    /// no committee function is kept and marked; a committee call (with a
    /// curator or without one) or another transaction at the position goes
    /// back to unresolved, and the resolver then reads it. The counts are
    /// kept, and a second run reads nothing and changes none.
    #[tokio::test]
    async fn rows_resolved_before_the_strict_rule_are_checked_again() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        let counts = repair_counts_now(&pool).await;
        // Three of the five are candidates: the `SetApproved` past the rescue
        // start and `OLDER`'s rescue are no curation.
        assert_eq!(
            (counts.unchecked, counts.complete()),
            (3, false),
            "{counts:?}"
        );
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            None,
            "unknown until checked"
        );

        let mut txs = fixture["transactions"].clone();
        txs[&fixture_hash(&fixture, "0x08a1d33095")]["input"] =
            json!(format!("0xa9059cbb{}", "00".repeat(64)));
        txs[&fixture_hash(&fixture, "0xa920b411d3")]["input"] = json!("0x0c53c51c00");
        // Tried three times already: a flip keeps that.
        sqlx::query(
            "UPDATE shop.collection_event_tx SET attempts = 3 WHERE block_number = 97732808",
        )
        .execute(&pool)
        .await
        .unwrap();
        let later = fixture_hash(&fixture, "0x3c860d157e");
        let (url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        chain
            .impostors
            .lock()
            .unwrap()
            .insert(later.clone(), format!("0x{:064x}", 7));
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let done = recheck_curators(&pool, &rpc).await.unwrap();
        assert_eq!(
            done,
            Rechecked {
                checked: 5,
                kept: 1,
                flipped: 4,
                unclassifiable: 1,
                deferred: 0
            }
        );
        assert_eq!(
            settlement_of(&pool, 97_163_148, 413).await,
            (true, None, true, None, 0)
        );
        for log in [9, 10] {
            assert_eq!(
                settlement_of(&pool, 97_732_792, log).await,
                (false, None, false, None, 1),
                "a curator: read again by the resolver"
            );
        }
        assert_eq!(
            settlement_of(&pool, 97_732_808, 165).await,
            unsettled("undecodable", 3)
        );
        // An undecodable call waits its backoff; a curator is read at once.
        let waits: Vec<(i64, i32, bool)> = sqlx::query_as(
            "SELECT block_number, log_index, retry_after > timezone('UTC', now()) \
             FROM shop.collection_event_tx WHERE NOT resolved AND block_number IN (97732792, 97732808) \
             ORDER BY 1, 2",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
        .into_iter()
        .map(|(b, l, w): (i64, i32, Option<bool>)| (b, l, w.unwrap_or(false)))
        .collect();
        assert_eq!(
            waits,
            [
                (97_732_792, 9, false),
                (97_732_792, 10, false),
                (97_732_808, 165, true)
            ]
        );
        assert_eq!(
            settlement_of(&pool, 97_780_435, 8).await,
            unsettled("other_tx", 1)
        );
        let forgotten: Option<i32> = sqlx::query_scalar(
            "SELECT tx_index FROM shop.collection_event_tx WHERE block_number = 97780435",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            forgotten, None,
            "another transaction's position is forgotten"
        );
        let mut conn = pool.acquire().await.unwrap();
        let status = curation_settlement(&mut conn, None).await.unwrap();
        drop(conn);
        assert_eq!(
            status["recheck"],
            json!({ "checked": 5, "kept": 1, "flipped": 4, "unclassifiable": 1 })
        );
        assert_eq!(status["reasons"]["other_tx"], 1, "{status}");
        assert_eq!(repair_counts_now(&pool).await.unchecked, 0);

        assert_eq!(
            recheck_curators(&pool, &rpc).await.unwrap(),
            Rechecked::default()
        );
        let mut conn = pool.acquire().await.unwrap();
        assert_eq!(
            curation_settlement(&mut conn, None).await.unwrap()["recheck"],
            status["recheck"]
        );
        drop(conn);

        // The resolver reads the returned rows under the strict rule.
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        retry_now(&pool).await;
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            4
        );
        assert!(repair_counts_now(&pool).await.complete());
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-8")))
        );
    }

    /// The check's other outcomes: no transaction at the position and an
    /// answer not well-formed go back to unresolved, unclassifiable; a failed
    /// request leaves its rows unchecked (unknown, counted against
    /// `complete`), deferred, until a later attempt reads them.
    #[tokio::test]
    async fn a_failed_check_leaves_the_row_unchecked() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.collection_event_tx SET tx_index = 999 WHERE block_number = 97163148",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut txs = fixture["transactions"].clone();
        txs[&fixture_hash(&fixture, "0x3c860d157e")]["from"] = json!("0xnot-an-address");
        let (url, chain) = curation_rpc(txs, curation_logs_of(&fixture)).await;
        chain.tx_errors.lock().unwrap().insert(97_732_792);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let done = recheck_curators(&pool, &rpc).await.unwrap();
        assert_eq!(
            done,
            Rechecked {
                checked: 3,
                kept: 0,
                flipped: 3,
                unclassifiable: 2,
                deferred: 2
            }
        );
        assert_eq!(
            settlement_of(&pool, 97_163_148, 413).await,
            unsettled("no_tx", 1)
        );
        assert_eq!(
            settlement_of(&pool, 97_780_435, 8).await,
            unsettled("malformed", 1)
        );
        for log in [9, 10] {
            assert_eq!(
                settlement_of(&pool, 97_732_792, log).await,
                (true, None, false, Some("rpc".to_string()), 1),
                "unchecked, deferred"
            );
        }
        let counts = repair_counts_now(&pool).await;
        assert_eq!((counts.unchecked, counts.complete()), (2, false));
        // `/v1/indexes`, with the walk's cursor past the events.
        bind_collections_cursor(&pool, 137).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer = 'collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let status = super::super::curation_attestation::read_status(&pool).await;
        assert_eq!(status["unchecked"], 2, "{status}");
        assert_eq!(
            status["reasons"],
            json!({ "undecodable": 0, "malformed": 1, "other_tx": 0, "no_tx": 1, "rpc": 2 })
        );
        assert_eq!(
            status["recheck"],
            json!({ "checked": 3, "kept": 0, "flipped": 3, "unclassifiable": 2 })
        );
        assert_eq!(
            recheck_curators(&pool, &rpc).await.unwrap(),
            Rechecked::default()
        );

        chain.tx_errors.lock().unwrap().clear();
        retry_now(&pool).await;
        let done = recheck_curators(&pool, &rpc).await.unwrap();
        assert_eq!((done.checked, done.flipped, done.deferred), (2, 2, 0));
        assert_eq!(repair_counts_now(&pool).await.unchecked, 0);
    }

    /// A check's write requires the row as it read it: one written since
    /// (a rewind, a resolution, any change) is left alone, and nothing is
    /// counted for it.
    #[tokio::test]
    async fn a_row_written_since_the_check_read_it_is_left_alone() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        let rows: Vec<Legacy> = sqlx::query_as(
            "SELECT block_number, log_index, tx_hash, tx_index, xmin::text AS version \
             FROM shop.collection_event_tx WHERE block_number = 97163148",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE shop.collection_event_tx SET attempts = attempts WHERE block_number = 97163148",
        )
        .execute(&pool)
        .await
        .unwrap();
        for verdict in [
            Verdict::Keep,
            Verdict::Flip(Some(Unsettled::Undecodable), false),
            Verdict::Defer,
        ] {
            let done = save_recheck(&pool, &rows, &[verdict]).await.unwrap();
            assert_eq!(done, Rechecked::default(), "{verdict:?}");
            assert_eq!(
                settlement_of(&pool, 97_163_148, 413).await,
                (true, None, false, None, 0),
                "{verdict:?}"
            );
        }
    }

    /// The read: a NULL curator resolved before the strict rule leaves its
    /// collection unknown; the same row marked strict is a proven call of no
    /// committee function, and the collection's newest curation is the one
    /// before it.
    #[tokio::test]
    async fn only_a_strict_null_curator_is_read_as_no_curation() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        assert_eq!(
            resolve_curators(&pool, &Rpc::at(&http, &url))
                .await
                .unwrap(),
            5
        );
        let set = |strict: bool| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "UPDATE shop.collection_event_tx SET curator = NULL, strict = $1 \
                     WHERE block_number = 97780435 AND log_index = 8",
                )
                .bind(strict)
                .execute(&pool)
                .await
                .unwrap();
            }
        };
        set(false).await;
        assert_eq!(latest_at(&pool, CREATED, 97_895_000).await, None);
        assert_eq!(repair_counts_now(&pool).await.unchecked, 1);
        set(true).await;
        assert_eq!(
            latest_at(&pool, CREATED, 97_895_000).await,
            Some(Some(subgraph_curation(&fixture, "-9")))
        );
        // A reason an older binary left on a row it then settled is not counted.
        sqlx::query(
            "UPDATE shop.collection_event_tx SET reason = 'undecodable' \
             WHERE block_number = 97732792 AND log_index = 9",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let status = curation_settlement(&mut conn, None).await.unwrap();
        assert_eq!(status["reasons"]["undecodable"], 0, "{status}");
    }

    /// Many legacy rows never starve the resolver of new events: with the
    /// check's reads stalled past its share, the gate's curation step still
    /// resolves the new events in the same attempt, and once the endpoint
    /// answers, the check makes progress too (half the resolver's page at
    /// most per attempt).
    #[tokio::test]
    async fn legacy_rows_never_starve_new_events() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(
            &mut conn,
            ChainNet::Matic,
            &fixture_logs_rows(&fixture["block_times"]),
        )
        .await
        .unwrap();
        let legacy: Vec<i64> = sqlx::query_scalar(
            "WITH picked AS ( \
                 SELECT e.block_number, e.log_index FROM shop.collection_event e \
                 WHERE e.network = 'matic' AND e.block_number NOT IN \
                       (SELECT block_number FROM shop.collection_event_tx) \
                 ORDER BY 1, 2 LIMIT 40) \
             INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved) \
             SELECT 'matic', block_number, log_index, \
                    '0x' || lpad(block_number::text || lpad(log_index::text, 6, '0'), 64, '0'), 0, true \
             FROM picked RETURNING block_number",
        )
        .fetch_all(&mut *conn)
        .await
        .unwrap();
        drop(conn);
        let page = 10_i64;
        assert!(legacy.len() as i64 > page, "{} legacy rows", legacy.len());
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain
            .tx_stalled
            .lock()
            .unwrap()
            .extend(legacy.iter().map(|b| *b as u64));
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);

        // The check's share is a third of the budget, 2 s, short of the 5 s
        // stall, and each of its requests may wait a quarter of it: the batch
        // and the first stalled request take 1 s of its 1.5 s of reads, which
        // leaves 500 ms for its selection and a slow runner, and its save has
        // the share's last 500 ms.
        let budget = std::time::Duration::from_secs(6);
        let (rechecked, resolved) = curate_within(&pool, &rpc, page, 5, budget).await;
        assert_eq!(
            resolved.unwrap(),
            5,
            "every new event, read past the stalled check"
        );
        let rechecked = rechecked.unwrap();
        assert_eq!(rechecked.checked, 0);
        assert!(rechecked.deferred > 0, "{rechecked:?}");
        let (deferred, due): (i64, i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE reason = 'rpc' AND attempts = 1 \
                                     AND retry_after > timezone('UTC', now())), \
                    count(*) FILTER (WHERE retry_after IS NULL OR retry_after <= timezone('UTC', now())) \
             FROM shop.collection_event_tx WHERE resolved AND curator IS NULL AND NOT strict",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            deferred, rechecked.deferred,
            "each stalled row reached is backed off"
        );
        assert_eq!(
            due + deferred,
            legacy.len() as i64,
            "the rest untouched, due"
        );
        assert_eq!(repair_counts_now(&pool).await.unresolved, 0);

        chain.tx_stalled.lock().unwrap().clear();
        retry_now(&pool).await;
        let (rechecked, _) = curate_within(&pool, &rpc, page, 5, budget).await;
        let rechecked = rechecked.unwrap();
        assert_eq!(rechecked.checked, page / 2, "{rechecked:?}");
        assert_eq!(
            rechecked.unclassifiable,
            page / 2,
            "no transaction at those positions"
        );
    }

    /// A stalled position never holds the healthy legacy rows: its batch and
    /// its own request each cost a quarter of the check's share, the other
    /// positions are read in the same attempt, and the stalled row is
    /// backed off (`rpc`), so later attempts read past it. It stays unchecked
    /// (unknown) while it stalls.
    #[tokio::test]
    async fn a_stalled_position_never_holds_the_healthy_legacy_rows() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.tx_stalled.lock().unwrap().insert(97_163_148);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // As in `legacy_rows_never_starve_new_events`: the check's share is a
        // third of the budget, 2 s, short of the 5 s stall, and each of its
        // requests may wait a quarter of it, so the batch and the stalled
        // request take 1 s of its 1.5 s of reads, leaving 500 ms for its
        // selection and a slow runner, and its save has the share's last
        // 500 ms. The row's backoff (30 s after its first attempt) outlasts
        // the two later attempts, 6 s each at most.
        let budget = std::time::Duration::from_secs(6);
        let (rechecked, resolved) =
            curate_within(&pool, &rpc, TXS_PER_GATE, TXS_PER_CHUNK, budget).await;
        let rechecked = rechecked.unwrap();
        assert_eq!(
            (rechecked.checked, rechecked.deferred),
            (4, 1),
            "{rechecked:?}"
        );
        assert_eq!(
            resolved.unwrap(),
            4,
            "the returned rows read in the same attempt"
        );
        let healthy: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM shop.collection_event_tx WHERE block_number <> 97163148 \
             AND resolved AND curator IS NULL AND NOT strict",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(healthy, 0);
        assert_eq!(
            settlement_of(&pool, 97_163_148, 413).await,
            (true, None, false, Some("rpc".to_string()), 1),
            "unchecked, backed off"
        );
        for _ in 0..2 {
            let (rechecked, _) =
                curate_within(&pool, &rpc, TXS_PER_GATE, TXS_PER_CHUNK, budget).await;
            assert_eq!(
                rechecked.unwrap(),
                Rechecked::default(),
                "the stalled row waits its backoff"
            );
        }
    }

    /// The check skips a locked legacy row. The resolver starts reading new
    /// events within the check's third of the budget while the lock is held.
    #[tokio::test]
    async fn a_locked_legacy_row_never_spends_the_resolvers_share() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.collection_event_tx SET resolved = false WHERE block_number <> 97163148",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let mut writer = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT 1 FROM shop.collection_event_tx WHERE block_number = 97163148 FOR UPDATE",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        let budget = std::time::Duration::from_secs(6);
        let started = std::time::Instant::now();
        let (rechecked, resolved) = tokio::time::timeout(
            std::time::Duration::from_secs(9),
            curate_within(&pool, &rpc, TXS_PER_GATE, TXS_PER_CHUNK, budget),
        )
        .await
        .expect("the curation step keeps to its budget");
        assert_eq!(resolved.unwrap(), 4, "the new events keep their share");
        assert_eq!(rechecked.unwrap().checked, 0, "the locked row is skipped");
        // The only legacy row is locked, so the first RPC belongs to the
        // resolver. Its arrival bounds the check independently of later I/O.
        let first = chain.first_request.get().unwrap().duration_since(started);
        assert!(
            first <= budget / 3,
            "the resolver's first RPC took {first:?}"
        );
        writer.rollback().await.unwrap();
        assert_eq!(
            settlement_of(&pool, 97_163_148, 413).await,
            (true, None, false, None, 0),
            "the locked row is left unchecked"
        );
    }

    #[tokio::test]
    async fn a_hanging_legacy_position_does_not_starve_healthy_legacy_rows() {
        let pool = crate::db::scratch::isolated_pool(4).await.unwrap();
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.tx_stalled.lock().unwrap().insert(97_163_148);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        for _ in 0..3 {
            let (r, n) = curate_within(
                &pool,
                &rpc,
                TXS_PER_GATE,
                TXS_PER_CHUNK,
                std::time::Duration::from_millis(1500),
            )
            .await;
            r.unwrap();
            n.unwrap();
        }
        let healthy: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.collection_event_tx WHERE block_number <> 97163148 AND resolved AND curator IS NULL AND NOT strict")
            .fetch_one(&pool).await.unwrap();
        let attempts: i32 = sqlx::query_scalar(
            "SELECT attempts FROM shop.collection_event_tx WHERE block_number=97163148",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            healthy, 0,
            "healthy rows still unchecked, stalled row attempts={attempts}"
        );
    }

    #[tokio::test]
    async fn a_locked_legacy_row_cannot_spend_the_new_rows_share() {
        let pool = crate::db::scratch::isolated_pool(4).await.unwrap();
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.collection_event_tx SET resolved=false WHERE block_number<>97163148",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let mut writer = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT 1 FROM shop.collection_event_tx WHERE block_number=97163148 FOR UPDATE",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            curate_within(
                &pool,
                &rpc,
                TXS_PER_GATE,
                TXS_PER_CHUNK,
                std::time::Duration::from_millis(1500),
            ),
        )
        .await;
        writer.rollback().await.unwrap();
        let (_, new) = result.expect(
            "the legacy row lock exhausted the whole 1.5 s gate budget and the 3 s test guard",
        );
        assert_eq!(new.unwrap(), 4, "new events must keep their share");
    }

    #[tokio::test]
    async fn a_position_miss_cannot_clear_a_replacement_siblings_index() {
        let pool = crate::db::scratch::isolated_pool(3).await.unwrap();
        legacy_curations(&pool, &curation_fixture()).await;
        let old: Legacy = sqlx::query_as("SELECT block_number, log_index, tx_hash, tx_index, xmin::text AS version FROM shop.collection_event_tx WHERE block_number=97732792 AND log_index=9")
            .fetch_one(&pool).await.unwrap();
        let idx = old.tx_index;
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("CREATE TEMP TABLE replaced ON COMMIT DROP AS SELECT * FROM shop.collection_event_tx WHERE block_number=97732792 AND log_index IN (9,10)").execute(&mut *tx).await.unwrap();
        sqlx::query("DELETE FROM shop.collection_event_tx WHERE block_number=97732792 AND log_index IN (9,10)").execute(&mut *tx).await.unwrap();
        sqlx::query("INSERT INTO shop.collection_event_tx SELECT * FROM replaced")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let done = save_recheck(
            &pool,
            &[old],
            &[Verdict::Flip(Some(Unsettled::OtherTx), true)],
        )
        .await
        .unwrap();
        let after:(bool,Option<i32>,Option<String>)=sqlx::query_as("SELECT resolved,tx_index,reason FROM shop.collection_event_tx WHERE block_number=97732792 AND log_index=10").fetch_one(&pool).await.unwrap();
        assert_eq!(
            (after, done.flipped),
            ((true, Some(idx), None), 0),
            "stale other_tx applied outside the chunk"
        );
    }
    #[test]
    fn missing_result_and_invalid_hash_are_malformed() {
        let expected = format!("0x{:064x}", 7);
        let explicit = reply_of(&json!({"jsonrpc":"2.0","id":0,"result":null}));
        assert!(matches!(explicit,Reply::Answer(v) if tx_answer(&v,&expected)==TxAnswer::Null));
        let missing = reply_of(&json!({"jsonrpc":"2.0","id":0}));
        let absent_reported =
            matches!(missing,Reply::Answer(v) if tx_answer(&v,&expected)==TxAnswer::Null);
        let other_reported = tx_answer(&json!({"hash":"not-a-hash"}), &expected) == TxAnswer::Other;
        assert_eq!(
            (absent_reported, other_reported),
            (false, false),
            "malformed answers reported as no_tx and other_tx"
        );
    }

    /// A row's transaction's other legacy rows at its position are read with
    /// it, each written through its own fenced write: here the other event
    /// of the transaction is beyond the page and not due yet, and both are
    /// checked by the one read.
    #[tokio::test]
    async fn a_rows_siblings_are_read_with_it() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        sqlx::query(
            "UPDATE shop.collection_event_tx SET attempts = 5 WHERE block_number <> 97732792",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE shop.collection_event_tx SET attempts = 1, \
                 retry_after = timezone('UTC', now()) + interval '1 hour' \
             WHERE block_number = 97732792 AND log_index = 10",
        )
        .execute(&pool)
        .await
        .unwrap();
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let done = recheck_until(&pool, &Rpc::at(&http, &url), 1, TXS_PER_CHUNK, deadline)
            .await
            .unwrap();
        assert_eq!((done.checked, done.flipped), (2, 2), "{done:?}");
        for log in [9, 10] {
            assert_eq!(
                settlement_of(&pool, 97_732_792, log).await,
                (false, None, false, None, 1),
                "a curator: both events read again by the resolver"
            );
        }
        assert_eq!(
            repair_counts_now(&pool).await.unchecked,
            1,
            "the others wait their turn"
        );
    }

    /// The resolver writes each row only as the selection took it, the
    /// transaction's other events included: an event of a transaction
    /// replaced (the same fields, a new version) while the attempt reads gets
    /// nothing, and the next attempt reads it.
    #[tokio::test]
    async fn a_replaced_event_of_a_transaction_is_left_for_its_own_read() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        *chain.meanwhile.lock().unwrap() = Some((
            pool.clone(),
            vec![
                "CREATE TABLE replaced_event AS SELECT * FROM shop.collection_event_tx \
                 WHERE block_number = 97732792 AND log_index = 10"
                    .into(),
                "DELETE FROM shop.collection_event_tx WHERE block_number = 97732792 AND log_index = 10"
                    .into(),
                "INSERT INTO shop.collection_event_tx SELECT * FROM replaced_event".into(),
            ],
        ));
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // One transaction per chunk: the first one's logs are answered while
        // the other transaction's event 10 is replaced.
        assert_eq!(
            resolve_curators_within(&pool, &rpc, TXS_PER_GATE, 1, CURATION_BUDGET)
                .await
                .unwrap(),
            4
        );
        assert_eq!(
            settlement_of(&pool, 97_732_792, 10).await,
            (false, None, false, None, 0),
            "written nothing"
        );
        let (resolved, curator, strict, _, _) = settlement_of(&pool, 97_732_792, 9).await;
        assert!(resolved && curator.is_some() && strict);
        assert_eq!(resolve_curators(&pool, &rpc).await.unwrap(), 1);
        let (resolved, curator, strict, _, _) = settlement_of(&pool, 97_732_792, 10).await;
        assert!(resolved && curator.is_some() && strict, "read again");
    }

    #[tokio::test]
    async fn a_failed_transaction_cannot_block_on_a_sleeping_sibling() {
        use std::time::Duration;
        let pool = crate::db::scratch::isolated_pool(4).await.unwrap();
        let fixture = curation_fixture();
        let mut write = pool.acquire().await.unwrap();
        insert_events(&mut write, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(write);
        // The resolver has already deferred log 10; its sibling is due.
        sqlx::query("UPDATE shop.collection_event_tx SET retry_after = now() + interval '6 hours' WHERE block_number = 97732792 AND log_index = 10").execute(&pool).await.unwrap();
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM shop.collection_event_tx WHERE block_number = 97732792 AND log_index = 10 FOR UPDATE").execute(&mut *writer).await.unwrap();
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.tx_errors.lock().unwrap().insert(97_732_792);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        // Drive the normal gate entry; allow twice its configured budget.
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            curate_within(
                &pool,
                &rpc,
                TXS_PER_GATE,
                TXS_PER_CHUNK,
                Duration::from_millis(1500),
            ),
        )
        .await;
        writer.rollback().await.unwrap();
        let (_, new) = result.expect(
            "one failing transaction waited for a non-due sibling past the whole gate budget",
        );
        assert_eq!(new.unwrap(), 3);
    }
    /// A row another writer holds is skipped, never waited on: it is left as
    /// it is for a later attempt, and every other event resolves in the same
    /// attempt, its transaction's other event included, while the lock is
    /// held.
    #[tokio::test]
    async fn a_held_event_is_skipped_and_the_rest_resolve() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let fixture = curation_fixture();
        let mut conn = pool.acquire().await.unwrap();
        insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
            .await
            .unwrap();
        drop(conn);
        let mut writer = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT 1 FROM shop.collection_event_tx \
             WHERE block_number = 97732792 AND log_index = 10 FOR UPDATE",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let (_, resolved) = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            curate_within(
                &pool,
                &rpc,
                TXS_PER_GATE,
                TXS_PER_CHUNK,
                std::time::Duration::from_secs(3),
            ),
        )
        .await
        .expect("the gate keeps to its budget");
        assert_eq!(resolved.unwrap(), 4, "every other event, under the lock");
        writer.rollback().await.unwrap();
        assert_eq!(
            settlement_of(&pool, 97_732_792, 10).await,
            (false, None, false, None, 0),
            "the held event left for a later attempt"
        );
        let (resolved, curator, strict, _, _) = settlement_of(&pool, 97_732_792, 9).await;
        assert!(resolved && curator.is_some() && strict);
    }

    /// A read that fails for a transaction settles nothing of its events
    /// taken while their retry is ahead: their retry state is left as it was,
    /// in the resolution and in the check alike; the due event is deferred.
    #[tokio::test]
    async fn a_failed_read_leaves_a_waiting_events_retry_alone() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
                return;
            };
            if legacy {
                legacy_curations(&pool, &fixture).await;
            } else {
                let mut conn = pool.acquire().await.unwrap();
                insert_events(&mut conn, ChainNet::Matic, &curation_rows(&fixture))
                    .await
                    .unwrap();
            }
            let later: chrono::NaiveDateTime = sqlx::query_scalar(
                "UPDATE shop.collection_event_tx SET attempts = 2, \
                     retry_after = timezone('UTC', now()) + interval '6 hours' \
                 WHERE block_number = 97732792 AND log_index = 10 RETURNING retry_after",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            let (url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            chain.tx_errors.lock().unwrap().insert(97_732_792);
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            if legacy {
                assert_eq!(recheck_curators(&pool, &rpc).await.unwrap().deferred, 1);
            } else {
                resolve_curators(&pool, &rpc).await.unwrap();
            }
            let rows: Vec<(i32, i32, Option<String>, Option<chrono::NaiveDateTime>)> =
                sqlx::query_as(
                    "SELECT log_index, attempts, reason, retry_after FROM shop.collection_event_tx \
                 WHERE block_number = 97732792 ORDER BY log_index",
                )
                .fetch_all(&pool)
                .await
                .unwrap();
            assert_eq!(
                (rows[0].1, rows[0].2.as_deref()),
                (1, Some("rpc")),
                "the due event deferred, legacy {legacy}"
            );
            assert_eq!(
                (rows[1].1, rows[1].2.as_deref(), rows[1].3),
                (2, None, Some(later)),
                "the waiting event left as it was, legacy {legacy}"
            );
        }
    }

    /// The attempt's row bound, for its memory.
    #[test]
    fn an_attempt_holds_twice_its_page_in_rows() {
        assert_eq!(rows_per_attempt(TXS_PER_GATE), 400);
        assert_eq!(rows_per_attempt(recheck_page(TXS_PER_GATE)), 200);
    }

    async fn run_oversized_failure(legacy: bool) {
        let pool = crate::db::scratch::isolated_pool(3).await.unwrap();
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        if !legacy {
            sqlx::query("UPDATE shop.collection_event_tx SET resolved = false")
                .execute(&pool)
                .await
                .unwrap();
        }
        let cap = rows_per_attempt(if legacy {
            recheck_page(TXS_PER_GATE)
        } else {
            TXS_PER_GATE
        });
        for table in ["collection_event", "collection_event_tx"] {
            let sql = format!(
                "INSERT INTO shop.{table} SELECT (jsonb_populate_record(NULL::shop.{table}, to_jsonb(e) || jsonb_build_object('log_index', g))).* FROM shop.{table} e CROSS JOIN generate_series(1000, 1000+$1::int-1) g WHERE e.network='matic' AND block_number=97163148 AND log_index=(SELECT min(log_index) FROM shop.{table} WHERE network='matic' AND block_number=97163148)"
            );
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(cap as i32)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                cap as u64
            );
        }
        let (url, chain) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        chain.tx_errors.lock().unwrap().insert(97_163_148);
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        for _ in 0..3 {
            if legacy {
                recheck_curators(&pool, &rpc).await.unwrap();
            } else {
                resolve_curators(&pool, &rpc).await.unwrap();
            }
        }
        let (waiting, untried, healthy): (i64,i64,i64) = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE block_number=97163148 AND attempts>0), count(*) FILTER (WHERE block_number=97163148 AND attempts=0), count(*) FILTER (WHERE block_number<>97163148 AND (attempts>0 OR strict)) FROM shop.collection_event_tx"
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(
            (waiting, untried, healthy),
            (cap + 1, 0, 4),
            "(deferred siblings, never-tried siblings, healthy events processed)"
        );
    }
    #[tokio::test]
    async fn large_failing_resolver_transaction_does_not_hide_due_events() {
        run_oversized_failure(false).await;
    }
    #[tokio::test]
    async fn large_failing_legacy_position_does_not_hide_due_events() {
        run_oversized_failure(true).await;
    }

    #[tokio::test]
    async fn one_locked_event_cannot_hide_a_healthy_group_that_fits_the_cap() {
        let pool = crate::db::scratch::isolated_pool(4).await.unwrap();
        let fixture = curation_fixture();
        legacy_curations(&pool, &fixture).await;
        sqlx::query("UPDATE shop.collection_event_tx SET resolved=false")
            .execute(&pool)
            .await
            .unwrap();
        let cap = rows_per_attempt(TXS_PER_GATE);
        // The second transaction already has two events. Make it exactly one cap.
        for table in ["collection_event", "collection_event_tx"] {
            let sql = format!(
                "INSERT INTO shop.{table} SELECT (jsonb_populate_record(NULL::shop.{table}, to_jsonb(e) || jsonb_build_object('log_index', g))).* FROM shop.{table} e CROSS JOIN generate_series(1000, 1000+$1::int-3) g WHERE e.network='matic' AND block_number=97732792 AND log_index=9"
            );
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(cap as i32)
                    .execute(&pool)
                    .await
                    .unwrap()
                    .rows_affected(),
                (cap - 2) as u64
            );
        }
        let mut writer = pool.begin().await.unwrap();
        sqlx::query(
            "SELECT 1 FROM shop.collection_event_tx WHERE block_number=97163148 FOR UPDATE",
        )
        .execute(&mut *writer)
        .await
        .unwrap();
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        let mut counts = Vec::new();
        for _ in 0..3 {
            counts.push(resolve_curators(&pool, &rpc).await.unwrap());
        }
        writer.rollback().await.unwrap();
        let first = resolve_curators(&pool, &rpc).await.unwrap();
        let next = resolve_curators(&pool, &rpc).await.unwrap();
        assert!(
            counts.iter().sum::<usize>() > 0,
            "resolved while lock stood: {counts:?}; after release: {first}, {next}"
        );
    }

    /// The rows a pass of the resolution, or of the check (`legacy`), takes
    /// at most.
    fn pass_rows(legacy: bool) -> i64 {
        rows_per_attempt(page_of(legacy))
    }

    /// The fixture's events, unresolved (`legacy` false) or as rows resolved
    /// before the strict rule (`legacy` true); `None` without a scratch
    /// database.
    async fn curations_of(legacy: bool) -> Option<PgPool> {
        let pool = crate::db::scratch::isolated_pool(4).await?;
        legacy_curations(&pool, &curation_fixture()).await;
        if !legacy {
            sqlx::query("UPDATE shop.collection_event_tx SET resolved = false")
                .execute(&pool)
                .await
                .unwrap();
        }
        Some(pool)
    }

    /// `copies` more events of `block`'s transaction, copied from its event
    /// at `log_index`, at log indexes `first..`.
    async fn copy_event(pool: &PgPool, block: i64, log_index: i32, first: i32, copies: i64) {
        for table in ["collection_event", "collection_event_tx"] {
            let sql = format!(
                "INSERT INTO shop.{table} SELECT (jsonb_populate_record(NULL::shop.{table}, \
                     to_jsonb(e) || jsonb_build_object('log_index', g))).* \
                 FROM shop.{table} e CROSS JOIN generate_series($3::int, $3::int + $4::int - 1) g \
                 WHERE e.network = 'matic' AND e.block_number = $1 AND e.log_index = $2"
            );
            let added = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(block)
                .bind(log_index)
                .bind(first)
                .bind(copies)
                .execute(pool)
                .await
                .unwrap()
                .rows_affected();
            assert_eq!(added, copies as u64);
        }
    }

    /// One pass of the resolution, or of the check (`legacy`), of `page`
    /// transactions (positions).
    async fn one_pass(pool: &PgPool, rpc: &Rpc<'_>, legacy: bool, page: i64) {
        one_pass_by(pool, rpc, legacy, page, TXS_PER_CHUNK).await;
    }

    /// [`one_pass`], `chunk` transactions (positions) read at a time.
    async fn one_pass_by(pool: &PgPool, rpc: &Rpc<'_>, legacy: bool, page: i64, chunk: usize) {
        let budget = std::time::Duration::from_secs(3);
        let deadline = std::time::Instant::now() + budget;
        if legacy {
            recheck_until(pool, rpc, page, chunk, deadline)
                .await
                .unwrap();
        } else {
            resolve_curators_until(pool, rpc, page, chunk, deadline, budget / 3)
                .await
                .unwrap();
        }
    }

    /// The page of a pass of the resolution, or of the check (`legacy`).
    fn page_of(legacy: bool) -> i64 {
        if legacy {
            recheck_page(TXS_PER_GATE)
        } else {
            TXS_PER_GATE
        }
    }

    /// The rows of `block` (all but it, `other`) a pass has read: `strict`
    /// once read, `attempts` once deferred or flipped; and those it has not.
    async fn progress_at(pool: &PgPool, block: i64, other: bool) -> (i64, i64) {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE strict OR attempts > 0), \
                    count(*) FILTER (WHERE NOT strict AND attempts = 0) \
             FROM shop.collection_event_tx \
             WHERE network = 'matic' AND (block_number = $1) <> $2",
        )
        .bind(block)
        .bind(other)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// A transaction first in line with one due event and more events
    /// waiting their retry than a pass takes rows: its waiting events never
    /// push the due work behind it out. In one pass its due event is read
    /// (and deferred, its read failing) and every other due event is read
    /// too; the waiting events keep their retry, in the resolution and in
    /// the check alike.
    #[tokio::test]
    async fn waiting_events_ahead_never_push_the_due_ones_out() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            let waiting = pass_rows(legacy) + 50;
            copy_event(&pool, 97_163_148, 413, 1000, waiting).await;
            sqlx::query(
                "UPDATE shop.collection_event_tx SET attempts = 1, \
                     retry_after = timezone('UTC', now()) + interval '6 hours' \
                 WHERE block_number = 97163148 AND log_index >= 1000",
            )
            .execute(&pool)
            .await
            .unwrap();
            let (url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            chain.tx_errors.lock().unwrap().insert(97_163_148);
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            let page = page_of(legacy);
            one_pass(&pool, &rpc, legacy, page).await;
            assert_eq!(
                progress_at(&pool, 97_163_148, true).await,
                (4, 0),
                "the due events behind it, legacy {legacy}"
            );
            let (_, _, strict, reason, attempts) = settlement_of(&pool, 97_163_148, 413).await;
            assert_eq!(
                (strict, reason.as_deref(), attempts),
                (false, Some("rpc"), 1),
                "its due event deferred, legacy {legacy}"
            );
            let untouched: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM shop.collection_event_tx \
                 WHERE block_number = 97163148 AND log_index >= 1000 \
                   AND attempts = 1 AND reason IS NULL AND NOT strict \
                   AND retry_after > timezone('UTC', now())",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                untouched, waiting,
                "the waiting events' retry, legacy {legacy}"
            );
        }
    }

    /// A row another writer holds, first in line, in a transaction whose
    /// other events are due, ahead of a transaction of exactly a pass's
    /// rows: the large transaction is read in the first pass and done by the
    /// next, and the held row is read once it is free, in the resolution and
    /// in the check alike.
    #[tokio::test]
    async fn a_held_row_ahead_never_holds_a_large_transaction_back() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            let rows = pass_rows(legacy);
            copy_event(&pool, 97_732_792, 9, 1000, rows - 2).await;
            copy_event(&pool, 97_163_148, 413, 2000, 2).await;
            let mut writer = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT 1 FROM shop.collection_event_tx \
                 WHERE block_number = 97163148 AND log_index = 413 FOR UPDATE",
            )
            .execute(&mut *writer)
            .await
            .unwrap();
            let (url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            let page = page_of(legacy);
            one_pass(&pool, &rpc, legacy, page).await;
            let (read, _) = progress_at(&pool, 97_732_792, false).await;
            assert!(
                read > 0,
                "the large transaction read in the first pass, legacy {legacy}"
            );
            one_pass(&pool, &rpc, legacy, page).await;
            assert_eq!(
                progress_at(&pool, 97_732_792, false).await,
                (rows, 0),
                "the large transaction done by the next pass, legacy {legacy}"
            );
            assert_eq!(
                progress_at(&pool, 97_163_148, false).await,
                (2, 1),
                "its free events read, the held one left as it was, legacy {legacy}"
            );
            writer.rollback().await.unwrap();
            one_pass(&pool, &rpc, legacy, page).await;
            assert_eq!(
                progress_at(&pool, 97_163_148, false).await,
                (3, 0),
                "the held row read once free, legacy {legacy}"
            );
        }
    }

    /// A transaction whose only due row another writer holds never takes a
    /// pass's slot while it is held, however few transactions a pass reads,
    /// and a pass's slots count transactions, not rows: passes of one
    /// transaction each read the three behind it, one per pass, in the
    /// resolution and in the check alike.
    #[tokio::test]
    async fn a_held_row_never_takes_the_head_slot_pass_after_pass() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            let mut writer = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT 1 FROM shop.collection_event_tx \
                 WHERE block_number = 97163148 AND log_index = 413 FOR UPDATE",
            )
            .execute(&mut *writer)
            .await
            .unwrap();
            let (url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            // 97,732,792 (two events), then 97,732,808, then 97,780,435.
            for read in [2, 3, 4] {
                one_pass(&pool, &rpc, legacy, 1).await;
                assert_eq!(
                    progress_at(&pool, 97_163_148, true).await,
                    (read, 4 - read),
                    "one transaction behind it per pass, legacy {legacy}"
                );
            }
            assert_eq!(
                progress_at(&pool, 97_163_148, false).await,
                (0, 1),
                "the held row left as it was, legacy {legacy}"
            );
            writer.rollback().await.unwrap();
        }
    }

    /// A transaction is one read a pass, its events waiting their retry
    /// included: they come with its due event, and take the verdict of the
    /// same read, even a transaction at a time, in the resolution and in the
    /// check alike.
    #[tokio::test]
    async fn a_transaction_is_read_once_a_pass_with_its_waiting_events() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            copy_event(&pool, 97_163_148, 413, 1000, 5).await;
            sqlx::query(
                "UPDATE shop.collection_event_tx SET attempts = 1, \
                     retry_after = timezone('UTC', now()) + interval '6 hours' \
                 WHERE block_number = 97163148 AND log_index >= 1000",
            )
            .execute(&pool)
            .await
            .unwrap();
            let (url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            one_pass_by(&pool, &rpc, legacy, page_of(legacy), 1).await;
            let reads = chain
                .tx_asked
                .lock()
                .unwrap()
                .iter()
                .filter(|(block, _)| *block == 97_163_148)
                .count();
            assert_eq!(reads, 1, "one read of the transaction, legacy {legacy}");
            // Resolved under the strict rule, or kept (strict) or returned
            // (unresolved) by the check.
            let settled: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM shop.collection_event_tx \
                 WHERE block_number = 97163148 \
                   AND CASE WHEN $1 THEN strict OR NOT resolved ELSE resolved AND strict END",
            )
            .bind(legacy)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(
                settled, 6,
                "every event of it took the read, legacy {legacy}"
            );
        }
    }

    /// A transaction with more due events than a pass holds rows is taken
    /// alone, up to them: the rest of it, and the transactions behind it,
    /// come in the next pass, in the resolution and in the check alike.
    #[tokio::test]
    async fn a_transaction_larger_than_a_pass_is_taken_alone_up_to_its_rows() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            let rows = pass_rows(legacy);
            copy_event(&pool, 97_163_148, 413, 1000, rows + 10).await;
            let (url, _) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            one_pass(&pool, &rpc, legacy, page_of(legacy)).await;
            assert_eq!(
                progress_at(&pool, 97_163_148, false).await,
                (rows, 11),
                "the pass's rows of it, legacy {legacy}"
            );
            assert_eq!(
                progress_at(&pool, 97_163_148, true).await,
                (0, 4),
                "taken alone, legacy {legacy}"
            );
            one_pass(&pool, &rpc, legacy, page_of(legacy)).await;
            assert_eq!(
                progress_at(&pool, 97_163_148, false).await,
                (rows + 11, 0),
                "the rest of it, legacy {legacy}"
            );
            assert_eq!(
                progress_at(&pool, 97_163_148, true).await,
                (4, 0),
                "the transactions behind it, legacy {legacy}"
            );
        }
    }

    /// Each answer's class, exactly: an envelope without a result is no
    /// answer, an error is a failure, an explicit `null` is no transaction,
    /// a missing hash or one that is no transaction hash is unreadable, a
    /// valid other hash is another transaction, and the event's own hash is
    /// its own (not well-formed without a sender and an input).
    #[test]
    fn each_answer_is_classified_exactly() {
        let own = format!("0x{:064x}", 7);
        let other = format!("0x{:064x}", 8);
        assert!(matches!(
            reply_of(&json!({"jsonrpc": "2.0", "id": 0})),
            Reply::Malformed
        ));
        assert!(matches!(
            reply_of(
                &json!({"jsonrpc": "2.0", "id": 0, "error": {"code": -32000, "message": "x"}})
            ),
            Reply::Failed
        ));
        assert!(matches!(
            reply_of(&json!({"jsonrpc": "2.0", "id": 0, "result": null})),
            Reply::Answer(Value::Null)
        ));
        assert_eq!(tx_answer(&Value::Null, &own), TxAnswer::Null);
        assert_eq!(tx_answer(&json!({}), &own), TxAnswer::Unreadable);
        assert_eq!(
            tx_answer(&json!({"hash": "not-a-hash"}), &own),
            TxAnswer::Unreadable
        );
        assert_eq!(tx_answer(&json!({"hash": other}), &own), TxAnswer::Other);
        assert_eq!(tx_answer(&json!({"hash": own}), &own), TxAnswer::Own(None));
    }

    /// An answer at a kept position that is not a transaction answer (a hash
    /// that is no transaction hash) says nothing of the position: the row
    /// keeps its index and is deferred (`malformed`), as for an envelope
    /// without a result, in the resolution and in the check alike.
    #[tokio::test]
    async fn an_unreadable_answer_keeps_the_index() {
        let fixture = curation_fixture();
        for legacy in [false, true] {
            let Some(pool) = curations_of(legacy).await else {
                return;
            };
            let (url, chain) =
                curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
            chain.impostors.lock().unwrap().insert(
                "0xeb17cbedea04c273524809e94afc37737800b9f340c6820b15b5c846c688da66".into(),
                "not-a-hash".into(),
            );
            let http = crate::http::Outbound::for_tests();
            let rpc = Rpc::at(&http, &url);
            one_pass(&pool, &rpc, legacy, page_of(legacy)).await;
            let rows: Vec<(bool, Option<i32>, Option<String>)> = sqlx::query_as(
                "SELECT resolved, tx_index, reason FROM shop.collection_event_tx \
                 WHERE block_number = 97732792 ORDER BY log_index",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            assert_eq!(
                rows,
                vec![(false, Some(3), Some("malformed".to_string())); 2],
                "legacy {legacy}"
            );
        }
    }

    async fn locked_siblings_cannot_displace_selected_rows(legacy: bool) {
        let pool = curations_of(legacy).await.unwrap();
        let fixture = curation_fixture();
        let page = page_of(legacy);
        let bound = rows_per_attempt(page);
        // Keep one free tail event in the same transaction as a locked prefix.
        copy_event(&pool, 97_163_148, 413, 1000, bound).await;
        let mut writer = pool.begin().await.unwrap();
        let locked: Vec<i32> = sqlx::query_scalar(
            "SELECT log_index FROM shop.collection_event_tx WHERE network='matic' AND block_number=97163148 ORDER BY log_index LIMIT $1 FOR UPDATE"
        ).bind(bound).fetch_all(&mut *writer).await.unwrap();
        assert_eq!(locked.len() as i64, bound);
        let (url, _) =
            curation_rpc(fixture["transactions"].clone(), curation_logs_of(&fixture)).await;
        let http = crate::http::Outbound::for_tests();
        let rpc = Rpc::at(&http, &url);
        for _ in 0..3 {
            one_pass(&pool, &rpc, legacy, page).await;
        }
        let oldest = progress_at(&pool, 97_163_148, false).await;
        let later = progress_at(&pool, 97_163_148, true).await;
        writer.rollback().await.unwrap();
        for _ in 0..2 {
            one_pass(&pool, &rpc, legacy, page).await;
        }
        assert_eq!(
            progress_at(&pool, 97_163_148, false).await,
            (bound + 1, 0),
            "release control"
        );
        assert_eq!(
            progress_at(&pool, 97_163_148, true).await,
            (4, 0),
            "release control"
        );
        assert_eq!(
            (oldest, later),
            ((1, bound), (4, 0)),
            "progress while the writer held the prefix"
        );
    }

    #[tokio::test]
    async fn resolver_keeps_the_rows_its_selection_admitted() {
        locked_siblings_cannot_displace_selected_rows(false).await;
    }

    #[tokio::test]
    async fn legacy_recheck_keeps_the_rows_its_selection_admitted() {
        locked_siblings_cannot_displace_selected_rows(true).await;
    }

    /// Cold-start path: some of the budget is spent reading the summary.
    #[tokio::test]
    async fn status_uses_one_deadline_for_summary_and_live_count() {
        use super::super::curation_attestation::status;
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = 97895000 WHERE indexer='collections'",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut a = pool.begin().await.unwrap();
        let mut b = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_status IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *a)
            .await
            .unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *b)
            .await
            .unwrap();
        let start = Instant::now();
        let (_, status) = tokio::join!(
            async move {
                tokio::time::sleep(Duration::from_millis(1400)).await;
                a.rollback().await.unwrap();
            },
            status(&pool)
        );
        let elapsed = start.elapsed();
        b.rollback().await.unwrap();
        assert!(status["rowless"].is_null());
        assert!(
            elapsed < Duration::from_millis(3000),
            "cold status took {elapsed:?}"
        );
    }

    /// Hold the real table from a different pool, then keep it held after
    /// the status returned.
    #[tokio::test]
    async fn a_timed_out_summary_releases_the_db_connection() {
        use super::super::curation_attestation::status;
        use std::time::Duration;
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        let other = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap();
        let mut lock = other.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_status IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let result = status(&pool).await;
        assert!(result["rowless"].is_null());
        let next = tokio::time::timeout(
            Duration::from_millis(1200),
            sqlx::query("SELECT 1").execute(&pool),
        )
        .await;
        lock.rollback().await.unwrap();
        assert!(
            matches!(next, Ok(Ok(_))),
            "sole connection still waiting in PostgreSQL after status returned: {next:?}"
        );
    }

    /// The refresh, its summary held five seconds and then the history
    /// locked, gives up within its ten seconds.
    #[tokio::test]
    async fn refresh_uses_one_ten_second_gate_budget() {
        use super::super::curation_attestation::refresh_status;
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query("UPDATE shop.chain_cursor SET last_block=97895000 WHERE indexer='collections'")
            .execute(&pool)
            .await
            .unwrap();
        let mut a = pool.begin().await.unwrap();
        let mut b = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_status IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *a)
            .await
            .unwrap();
        sqlx::query("LOCK TABLE shop.collection_event IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *b)
            .await
            .unwrap();
        let start = Instant::now();
        let (_, result) = tokio::join!(
            async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                a.rollback().await.unwrap();
            },
            refresh_status(&pool)
        );
        let elapsed = start.elapsed();
        b.rollback().await.unwrap();
        assert!(result.is_err());
        assert!(
            elapsed < Duration::from_secs(12),
            "refresh held the gate {elapsed:?}"
        );
    }

    /// Runs only on a cluster that names a synchronous standby
    /// (`synchronous_standby_names = audit_standby`, the default commit
    /// `local`) which never connects; elsewhere it returns at once. The
    /// refresh's commit must not wait for that standby past its deadline.
    #[tokio::test]
    async fn refresh_commit_shares_the_writes_remaining_budget() {
        use super::super::curation_attestation::refresh_status;
        use std::time::{Duration, Instant};
        let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
            return;
        };
        pre_upgrade(&pool, &curation_fixture()).await;
        sqlx::query("UPDATE shop.chain_cursor SET last_block=97895000 WHERE indexer='collections'")
            .execute(&pool)
            .await
            .unwrap();
        let other = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(pool.connect_options().as_ref().clone())
            .await
            .unwrap();
        // The private test cluster's default is local. Only this one session waits for an acknowledgement.
        let standby: String = sqlx::query_scalar("SHOW synchronous_standby_names")
            .fetch_one(&pool)
            .await
            .unwrap();
        if standby != "audit_standby" {
            return;
        }
        sqlx::query("SET synchronous_commit='on'")
            .execute(&pool)
            .await
            .unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&pool)
            .await
            .unwrap();
        let mut lock = other.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_status IN SHARE MODE")
            .execute(&mut *lock)
            .await
            .unwrap();
        let start = Instant::now();
        let (_, got) = tokio::join!(
            async move {
                tokio::time::sleep(Duration::from_secs(5)).await;
                lock.rollback().await.unwrap();
            },
            refresh_status(&pool)
        );
        eprintln!(
            "refresh returned at {:?}, result {:?}",
            start.elapsed(),
            got
        );
        let waiting: Option<String> =
            sqlx::query_scalar("SELECT wait_event FROM pg_stat_activity WHERE pid=$1")
                .bind(pid)
                .fetch_one(&other)
                .await
                .unwrap();
        let next = tokio::time::timeout(
            Duration::from_millis(1200),
            sqlx::query("SELECT 1").execute(&pool),
        )
        .await;
        assert!(
            matches!(next, Ok(Ok(_))),
            "after the refresh deadline, backend was {waiting:?} and still unavailable: {next:?}"
        );
    }

    /// With no collections cursor, a live read has every count unknown, and
    /// so `stale`.
    #[tokio::test]
    async fn stale_when_every_count_is_unknown() {
        use super::super::curation_attestation::status;
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let live = status(&pool).await;
        assert!(live["rowless"].is_null());
        assert_eq!(live["stale"], serde_json::json!(true), "live={live}");
    }
}
