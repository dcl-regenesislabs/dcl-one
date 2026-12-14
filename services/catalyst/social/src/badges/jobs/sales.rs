//! The Polygon shop logs → emotionista and fashionista. Upstream counted the
//! collections subgraph's L2 `sales` (primary mints, orders, bids) per
//! transaction hash; here the same sales come from the logs shop indexes on
//! Polygon:
//!
//! - `shop.sale_event` `mint` (a CollectionStore issue, the beneficiary
//!   buys) and `bid_accepted` (ERC721BidV2, the bidder buys);
//! - `shop.trade_event` `traded` (the off-chain marketplace, which the
//!   subgraph did not index: each good's beneficiary buys, else a listing's
//!   caller or a bid's signer);
//! - `shop.nft_event` `order_successful` (the legacy marketplace: its buyer;
//!   a row indexed without its transaction hash is counted by its chain
//!   position).
//!
//! When the buyer of any of them is a relay ([`RELAY_BUYERS`]: the fiat and
//! cross-chain relays, an order router, the CreditsManager), the purchase
//! counts for the recipient of the relay's own first `transfer` of the token
//! after the purchase in its block and transaction (`shop.nft_event`; a
//! transfer row indexed without its hash is matched by position), and for
//! nobody when the relay still holds the token then or hands it to another
//! relay. The token is the sale's or the order's `token_id` (a mint's is the
//! issued token), a trade's ERC721 good's `value`, or, for a trade's
//! collection item good, any token of that item: two units of one item
//! relayed in one trade resolve to the same first forward, so one wallet is
//! credited. An accepted bid whose bidder is a relay credits nobody and is
//! never looked up: ERC721BidV2 hands the token to the bidder inside the
//! seller's transaction, where the relay cannot forward it, so it never waits
//! for the nft index.
//!
//! A relayed mint, trade or order that would earn a badge holds its log's
//! cursor until the nft index has published its block, and, for a mint or a
//! trade, until that
//! index walks the token's contract at it (a `shop.nft_contract` row from
//! that block, or a completed backfill below it), so a forward not indexed
//! yet is never read as a kept token. With the default
//! `BADGES_EVENT_MAX_AGE_SECS=0` it holds however long the nft index takes
//! (a stalled index holds the sales and trade cursors for every wallet, seen
//! as a growing `badges_processor_cursor_lag`); with a maximum age, one that
//! grows older than it is passed without a badge, logged as a warning and
//! counted in `badges_relay_forward_expired_total`. On a database with no
//! nft index cursor on Polygon (`MARKETPLACE_NFT_INDEX_ENABLED` off
//! everywhere), a relay purchase credits nobody and never waits; the job
//! warns once at its first pass. A sale or a trade by any other wallet does
//! not wait for the nft index.
//!
//! Only a paid purchase counts:
//!
//! - a mint whose `price` (what the store's `Bought` in the same
//!   transaction charged for it) is above zero; a mint the index could not
//!   pair with a `Bought` line has no price and does not count;
//! - an accepted bid whose `price` is above zero;
//! - a trade with at least one payment leg (`assetType` 1, ERC20, or 2,
//!   USD-pegged MANA) of non-zero `value` on the side opposite its goods
//!   (`received` when the signer sent the goods, `sent` when the signer
//!   received them). The rule holds for the whole trade: when it pays, every
//!   good it moves counts for that good's buyer, however many goods share
//!   the payment;
//! - a legacy order whose `amount` (the order's price) is above zero.
//!
//! A free one credits nobody and never waits: like a sale too old for a
//! badge, it is passed at once, whether its item is catalogued or not.
//! Progress already earned is kept.
//!
//! An item's category is its mirrored `shop.items.item_type`. Each log table
//! is read only up to the block its index has published (the publish marker
//! on `shop.chain_cursor`, the shop's own readiness rule), from its own cursor
//! (`sales:<table>:matic`, block and log index), which starts at the
//! published block.
//!
//! A sale of an item the items mirror does not hold yet holds its cursor
//! (the logs are read in chain order, so the sales after it wait too) until
//! the item appears or the mirror completes a pass
//! [`ITEM_WAIT_SECS`](crate::shared::collections::ITEM_WAIT_SECS) after the
//! sale: a complete pass walks every item and at the defaults takes
//! minutes, so an item still missing then is not a collection item the
//! mirror will ever hold (a bid on a foreign ERC721), and the sale is passed
//! without effect. A mirror that stops completing passes holds the sales,
//! so the job runs only with `MARKETPLACE_MIRRORS_ENABLED`, or once the
//! collections index owns Polygon (`MARKETPLACE_COLLECTIONS_INDEX_OWNS`
//! lists `matic`).
//!
//! Once the collections index owns Polygon, every paid sale with a good waits
//! instead for the index's publication over its block, whether its item
//! has a row or not: a row read before then may be a rewound branch's
//! ([`ItemWait::decide`]). It waits however long that takes, so no sale is
//! given up because the job fell behind; an index that refuses for good
//! holds the job until it is fixed or Polygon is handed back to the mirrors
//! (`MARKETPLACE_COLLECTIONS_INDEX_OWNS`), and it then drains under that
//! rule. A held cursor shows as a growing `badges_processor_cursor_lag`
//! (blocks behind the published block).
//!
//! A sale older than `max_event_age` gets no badge, so it never waits; one
//! that grows older than it while it waits passes without a badge too, as
//! under the mirrors. A free sale never waits either.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;
use sqlx::PgConnection;

use super::super::evaluators as ev;
use super::{Pass, award, completed, init_cursor, lock_cursor};
use crate::chain_index::catalogue::{self, ItemWait, Waited};
use crate::identity::Address;

pub(crate) use crate::shared::collections::ITEM_SHIFT;
use crate::shared::collections::item_pass_after;
/// The chain the publish marker asks of an `ethereum` cursor. Its value
/// never matters here: the badge sales read only Polygon's cursors
/// (`network = 'matic'`).
const ETHEREUM_CHAIN: i64 = 1;
const ASSET_TYPE_ERC20: i64 = 1;
const ASSET_TYPE_USD_PEGGED_MANA: i64 = 2;
const ASSET_TYPE_ERC721: i64 = 3;
const ASSET_TYPE_COLLECTION_ITEM: i64 = 4;
const ZERO_ADDRESS: &str = "0x0000000000000000000000000000000000000000";
/// The callers that buy on a user's behalf and forward the token in the same
/// transaction: the fiat and cross-chain relays, a fee-taking order router,
/// then every CreditsManager deployment (Polygon, then Amoy). A purchase
/// whose buyer is one of them counts for the recipient of the relay's own
/// first forward of the token after the purchase in its block
/// ([`forwards`]), so a later hand-on in the block credits nobody else.
const RELAY_BUYERS: [&str; 11] = [
    "0xed038688ecf1193f8d9717eb3930f0bf0d745cb4",
    "0xea749fd6ba492dbc14c24fe8a3d08769229b896c",
    "0x6a03991dfa9d661ef7ad3c6f88b31f16e5a282cf",
    "0xe9f961e6ded4e1476bbee4faab886d63a2493eb9",
    "0x8b3a40ca1b6f5cafc99d112a4d02e897d1fd8cc5",
    "0x31102fd8ab1303b847c1f8735b877acbad958aa4",
    "0xb40a9a1afde767025626e9b0c17e028b6305d8b0",
    "0x1985fa82b531cb4e20f103787eba99de67b5c25c",
    "0xa1691afad71b9a92d329f1a95c39d3077d8f2f5f",
    "0x037566bc90f85e76587e1b07f9184585f09c1420",
    "0x8052a560e6e6ac86eeb7e711a4497f639b322fb3",
];

fn is_relay(address: &str) -> bool {
    RELAY_BUYERS.iter().any(|r| r.eq_ignore_ascii_case(address))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Log {
    Sale,
    Trade,
    Order,
}

impl Log {
    pub const ALL: [Log; 3] = [Log::Sale, Log::Trade, Log::Order];

    pub fn source(self) -> &'static str {
        match self {
            Log::Sale => "sales:sale_event:matic",
            Log::Trade => "sales:trade_event:matic",
            Log::Order => "sales:nft_event:matic",
        }
    }

    fn indexer(self) -> &'static str {
        match self {
            Log::Sale => "sales",
            Log::Trade => "trade_events",
            Log::Order => "nft",
        }
    }

    fn rows_sql(self) -> String {
        match self {
            Log::Sale => format!(
                "SELECT e.block_number, e.log_index, e.block_time, e.buyer, e.tx_hash, \
                        e.contract_address::text AS contract_address, e.token_id::text AS token_id, \
                        NULL::jsonb AS assets, NULL::text AS caller, \
                        CASE WHEN i.item_type IS NULL THEN '{{}}'::text[] ELSE ARRAY[i.item_type] END AS item_types, \
                        coalesce(e.price > 0, false) AS paid, e.kind = 'bid_accepted' AS bid \
                 FROM shop.sale_event e \
                 LEFT JOIN shop.items i ON i.network = e.network AND i.contract_address = e.contract_address \
                   AND i.item_id = CASE WHEN e.kind = 'mint' THEN e.item_id ELSE div(e.token_id, {ITEM_SHIFT}) END \
                 WHERE e.network = 'matic' AND e.kind IN ('mint', 'bid_accepted') \
                   AND (e.block_number, e.log_index) > ($1, $2) AND e.block_number <= $3 \
                 ORDER BY e.block_number, e.log_index LIMIT $4"
            ),
            Log::Trade => {
                "SELECT e.block_number, e.log_index, e.block_time, e.signer AS buyer, e.tx_hash, \
                        NULL::text AS contract_address, NULL::text AS token_id, e.assets, e.caller, '{}'::text[] AS item_types, false AS paid, false AS bid \
                 FROM shop.trade_event e \
                 WHERE e.network = 'matic' AND e.kind = 'traded' \
                   AND (e.block_number, e.log_index) > ($1, $2) AND e.block_number <= $3 \
                 ORDER BY e.block_number, e.log_index LIMIT $4"
                    .to_string()
            }
            Log::Order => format!(
                "SELECT e.block_number, e.log_index, e.block_time, e.to_address AS buyer, \
                        coalesce(e.tx_hash, 'nft_event:matic:' || e.block_number || ':' || e.log_index) AS tx_hash, \
                        e.contract_address::text AS contract_address, e.token_id::text AS token_id, \
                        NULL::jsonb AS assets, NULL::text AS caller, \
                        CASE WHEN i.item_type IS NULL THEN '{{}}'::text[] ELSE ARRAY[i.item_type] END AS item_types, \
                        coalesce(e.amount > 0, false) AS paid, false AS bid \
                 FROM shop.nft_event e \
                 LEFT JOIN shop.items i ON i.network = e.network AND i.contract_address = e.contract_address \
                   AND i.item_id = div(e.token_id, {ITEM_SHIFT}) \
                 WHERE e.network = 'matic' AND e.kind = 'order_successful' \
                   AND (e.block_number, e.log_index) > ($1, $2) AND e.block_number <= $3 \
                 ORDER BY e.block_number, e.log_index LIMIT $4"
            ),
        }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    block_number: i64,
    log_index: i32,
    block_time: i64,
    buyer: Option<String>,
    tx_hash: String,
    /// The token a mint, an accepted bid or an order moved; a trade names
    /// its goods in `assets`.
    contract_address: Option<String>,
    token_id: Option<String>,
    assets: Option<Value>,
    caller: Option<String>,
    item_types: Vec<String>,
    /// The price of a mint, an accepted bid or an order is above zero; a
    /// trade's payment is read from its `assets` ([`trade_paid`]) once the
    /// row is fetched.
    paid: bool,
    /// An accepted bid (ERC721BidV2): a relay that is its bidder receives the
    /// token inside the seller's transaction and cannot forward it there, so
    /// it credits nobody and is never probed.
    bid: bool,
}

/// The badge a sold item's type counts for (`item-sold` `category`).
fn badge_of(item_type: &str) -> &'static str {
    if item_type.starts_with("emote") {
        ev::EMOTIONISTA
    } else {
        ev::FASHIONISTA
    }
}

/// (asset type, contract, value) of a Traded good.
type Good = (i64, String, String);

/// The goods (an ERC721 token or a collection item) of one side of a Traded
/// log, each with its non-zero beneficiary.
fn side(assets: &Value, key: &str) -> Vec<(Good, Option<String>)> {
    assets[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let kind = match &a["assetType"] {
                Value::Number(n) => n.as_i64()?,
                Value::String(s) => s.parse().ok()?,
                _ => return None,
            };
            let beneficiary = a["beneficiary"]
                .as_str()
                .map(str::to_ascii_lowercase)
                .filter(|b| b != ZERO_ADDRESS);
            Some((
                (
                    kind,
                    a["contractAddress"].as_str()?.to_ascii_lowercase(),
                    a["value"].as_str()?.to_string(),
                ),
                beneficiary,
            ))
        })
        .filter(|((kind, _, _), _)| {
            *kind == ASSET_TYPE_ERC721 || *kind == ASSET_TYPE_COLLECTION_ITEM
        })
        .collect()
}

/// A Traded log's goods, each with its buyer: the signer sent the goods (a
/// listing) or received them (a bid), and each went to its beneficiary, else
/// to the caller or the signer (`Marketplace._transferAssets`).
fn trade(row: &Row) -> Vec<(String, Good)> {
    let Some(assets) = row.assets.as_ref() else {
        return Vec::new();
    };
    let sent = side(assets, "sent");
    let (goods, to) = if sent.is_empty() {
        (side(assets, "received"), row.buyer.as_deref())
    } else {
        (sent, row.caller.as_deref())
    };
    goods
        .into_iter()
        .filter_map(|(good, beneficiary)| {
            let buyer = beneficiary.or_else(|| to.map(str::to_ascii_lowercase))?;
            Some((buyer, good))
        })
        .collect()
}

/// A Traded log pays for its goods: the side opposite them (the side
/// [`trade`] does not take its goods from) holds an ERC20 or USD-pegged MANA
/// leg whose `value` is not zero.
fn trade_paid(row: &Row) -> bool {
    let Some(assets) = row.assets.as_ref() else {
        return false;
    };
    let payment = if side(assets, "sent").is_empty() {
        "sent"
    } else {
        "received"
    };
    assets[payment].as_array().into_iter().flatten().any(|a| {
        let kind = match &a["assetType"] {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        };
        let value = a["value"].as_str().unwrap_or("");
        matches!(kind, Some(ASSET_TYPE_ERC20 | ASSET_TYPE_USD_PEGGED_MANA))
            && !value.is_empty()
            && value.bytes().all(|b| b.is_ascii_digit())
            && value.bytes().any(|b| b != b'0')
    })
}

/// The mirrored item types of Traded goods, by (contract, value).
async fn trade_item_types(
    conn: &mut PgConnection,
    goods: &[Good],
) -> Result<HashMap<(String, String), String>, sqlx::Error> {
    if goods.is_empty() {
        return Ok(HashMap::new());
    }
    let contracts: Vec<&str> = goods.iter().map(|g| g.1.as_str()).collect();
    let values: Vec<&str> = goods.iter().map(|g| g.2.as_str()).collect();
    let tokens: Vec<bool> = goods.iter().map(|g| g.0 == ASSET_TYPE_ERC721).collect();
    let rows: Vec<(String, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT u.c, u.v, i.item_type \
         FROM unnest($1::text[], $2::text[], $3::bool[]) AS u(c, v, t) \
         JOIN shop.items i ON i.network = 'matic' AND i.contract_address = u.c \
           AND i.item_id = CASE WHEN u.t THEN div(u.v::numeric, {ITEM_SHIFT}) ELSE u.v::numeric END \
         WHERE u.v ~ '^[0-9]{{1,78}}$'"
    )))
    .bind(&contracts)
    .bind(&values)
    .bind(&tokens)
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(|(c, v, t)| ((c, v), t)).collect())
}

/// What one purchase moved to its buyer: a token (`token`), or, for a
/// trade's collection item good, a token of the item `value` issued then.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Moved {
    contract: String,
    value: String,
    token: bool,
}

/// A relay's purchase at (block, log index) of what it `Moved`.
type Probe = (i64, i32, String, Moved);

/// Where a relay's purchase went.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Forward {
    /// The relay's first `transfer` of the token after the purchase, in its
    /// block and transaction, went to this wallet.
    To(String),
    /// The relay kept the token past its transaction, handed it to another
    /// relay, or no nft index runs to tell: nobody is credited.
    Held,
    /// The nft index has not published the block, or does not walk the
    /// contract at it yet: the forward cannot be told from a kept token.
    Pending,
}

/// What the nft index can tell in the page's snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NftIndex {
    /// No `nft` cursor on Polygon: the index does not run on this database,
    /// so no forward will ever be indexed.
    Absent,
    /// The block it has published, if it currently publishes one.
    At(Option<i64>),
}

/// The nft index's state at `now`: its publish marker, as [`published`]
/// reads it, or [`NftIndex::Absent`] when it has no cursor.
async fn nft_index(
    conn: &mut PgConnection,
    now: chrono::NaiveDateTime,
) -> Result<NftIndex, sqlx::Error> {
    let at: Option<Option<i64>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT CASE WHEN {published} THEN c.folded_block END FROM shop.chain_cursor c \
         WHERE c.indexer = $1 AND c.network = 'matic'",
        published = catalogue::published_sql_on("c", "$2", ETHEREUM_CHAIN, super::POLYGON_CHAIN)
    )))
    .bind(Log::Order.indexer())
    .bind(now)
    .fetch_optional(conn)
    .await?;
    Ok(at.map_or(NftIndex::Absent, NftIndex::At))
}

/// The transaction a row's purchase was made in, lowercased; `None` for a
/// legacy order indexed without its hash (keyed by its chain position).
fn purchase_tx(row: &Row) -> Option<String> {
    row.tx_hash
        .starts_with("0x")
        .then(|| row.tx_hash.to_ascii_lowercase())
}

/// The forward of each relay purchase in `probes` (each with its purchase's
/// transaction), read from the nft index's `transfer` rows
/// (`shop.nft_event`) in the snapshot that read `nft`. With `coverage`, a
/// contract the walk does not cover at the purchase's block (no
/// `shop.nft_contract` row walking it from there, or a backfill still owed
/// below it) is `Pending`; a legacy order, read from the nft index itself,
/// does not ask. A transfer in another transaction than the purchase is not
/// its forward; a row indexed without its hash is matched by position.
///
/// A probe reads the nft index's rows after the purchase in its block (a
/// primary key range), or a single token's rows (`nft_event_token_idx`),
/// never every transfer of an item or of a relay: `from_address` is compared
/// through `lower` so that `nft_event_transfer_from_idx`, which would walk
/// every transfer the relay ever made, cannot drive it. Each probe also
/// reads `shop.nft_contract` by primary key.
async fn forwards(
    conn: &mut PgConnection,
    probes: &[(Probe, Option<String>)],
    nft: NftIndex,
    coverage: bool,
) -> Result<HashMap<Probe, Forward>, sqlx::Error> {
    let nft_until = match nft {
        NftIndex::Absent => {
            return Ok(probes
                .iter()
                .map(|(p, _)| (p.clone(), Forward::Held))
                .collect());
        }
        NftIndex::At(until) => until,
    };
    if probes.is_empty() {
        return Ok(HashMap::new());
    }
    let contracts: Vec<&str> = probes.iter().map(|p| p.0.3.contract.as_str()).collect();
    let blocks: Vec<i64> = probes.iter().map(|p| p.0.0).collect();
    let logs: Vec<i32> = probes.iter().map(|p| p.0.1).collect();
    let relays: Vec<String> = probes.iter().map(|p| p.0.2.to_ascii_lowercase()).collect();
    let values: Vec<&str> = probes.iter().map(|p| p.0.3.value.as_str()).collect();
    let tokens: Vec<bool> = probes.iter().map(|p| p.0.3.token).collect();
    let txs: Vec<Option<&str>> = probes.iter().map(|p| p.1.as_deref()).collect();
    let after = "t.network = 'matic' AND t.block_number = u.b AND t.log_index > u.l \
                 AND t.kind = 'transfer' AND t.contract_address = u.c";
    let by = "lower(t.from_address) = u.r \
              AND (u.h IS NULL OR t.tx_hash IS NULL OR lower(t.tx_hash) = u.h)";
    let rows: Vec<(i64, bool, Option<String>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT u.i, \
                EXISTS (SELECT 1 FROM shop.nft_contract k \
                    WHERE k.network = 'matic' AND k.contract_address = u.c \
                      AND (k.walked_from_block <= u.b OR (k.backfill_from_block <= u.b \
                           AND coalesce(k.backfilled_to_block, k.backfill_from_block - 1) >= k.walked_from_block - 1))) AS covered, \
                CASE WHEN u.t THEN \
                    (SELECT lower(t.to_address) FROM shop.nft_event t \
                     WHERE {after} AND t.token_id = r.lo AND {by} ORDER BY t.log_index LIMIT 1) \
                ELSE \
                    (SELECT lower(t.to_address) FROM shop.nft_event t \
                     WHERE {after} AND t.token_id BETWEEN r.lo AND r.hi AND {by} ORDER BY t.log_index LIMIT 1) \
                END AS forwarded_to \
         FROM unnest($1::text[], $2::bigint[], $3::int[], $4::text[], $5::text[], $6::bool[], $7::text[]) \
              WITH ORDINALITY AS u(c, b, l, r, v, t, h, i) \
         CROSS JOIN LATERAL (SELECT CASE WHEN u.t THEN u.v::numeric ELSE u.v::numeric * {ITEM_SHIFT} END AS lo, \
                                    CASE WHEN u.t THEN u.v::numeric ELSE (u.v::numeric + 1) * {ITEM_SHIFT} - 1 END AS hi) r \
         WHERE u.v ~ '^[0-9]{{1,78}}$'"
    )))
    .bind(&contracts)
    .bind(&blocks)
    .bind(&logs)
    .bind(&relays)
    .bind(&values)
    .bind(&tokens)
    .bind(&txs)
    .fetch_all(conn)
    .await?;
    let mut found = HashMap::new();
    for (i, covered, to) in rows {
        let Some((probe, _)) = usize::try_from(i - 1).ok().and_then(|i| probes.get(i)) else {
            continue;
        };
        let forward = if nft_until.is_none_or(|until| probe.0 > until) || (coverage && !covered) {
            Forward::Pending
        } else {
            match to {
                Some(to) if !is_relay(&to) => Forward::To(to),
                _ => Forward::Held,
            }
        };
        found.insert(probe.clone(), forward);
    }
    Ok(found)
}

/// One purchase before its relay is resolved: (buyer, item types, what it
/// moved).
type Purchase = (String, Vec<String>, Option<Moved>);

/// A row's purchases before relays are resolved, and whether a trade's good
/// lacks its item type.
fn purchases(
    log: Log,
    row: &Row,
    traded: &HashMap<(String, String), String>,
) -> (Vec<Purchase>, bool) {
    if log == Log::Trade {
        let goods = trade(row);
        let total = goods.len();
        let bought: Vec<_> = goods
            .into_iter()
            .filter_map(|(buyer, (kind, contract, value))| {
                let t = traded.get(&(contract.clone(), value.clone()))?;
                let moved = Moved {
                    contract,
                    value,
                    token: kind == ASSET_TYPE_ERC721,
                };
                Some((buyer, vec![t.clone()], Some(moved)))
            })
            .collect();
        let unmirrored = bought.len() < total;
        return (bought, unmirrored);
    }
    let moved = row
        .contract_address
        .clone()
        .zip(row.token_id.clone())
        .map(|(contract, value)| Moved {
            contract: contract.to_ascii_lowercase(),
            value,
            token: true,
        });
    let bought: Vec<_> = row
        .buyer
        .clone()
        .map(|b| (b.to_ascii_lowercase(), row.item_types.clone(), moved))
        .into_iter()
        .collect();
    (bought, false)
}

/// The block `log`'s index has published at `now`, when it has: the publish
/// marker ([`catalogue::published_sql_on`]: the whole history walked, a fold
/// published within 30 minutes, bound to Polygon and out of quarantine). A
/// pass walks past it before it folds, so every row is read up to it, in
/// the snapshot that read it.
async fn published(
    conn: &mut PgConnection,
    log: Log,
    now: chrono::NaiveDateTime,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT c.folded_block FROM shop.chain_cursor c \
         WHERE c.indexer = $1 AND c.network = 'matic' AND {published}",
        published = catalogue::published_sql_on("c", "$2", ETHEREUM_CHAIN, super::POLYGON_CHAIN)
    )))
    .bind(log.indexer())
    .bind(now)
    .fetch_optional(conn)
    .await
    .map(Option::flatten)
}

pub(super) async fn run(pass: &Pass) -> anyhow::Result<u64> {
    // Once per process, at the job's first pass: without an nft index on
    // this database, every relay purchase credits nobody.
    static NFT_INDEX_CHECKED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if !NFT_INDEX_CHECKED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        let mut conn = pass.pool.acquire().await?;
        if nft_index(&mut conn, crate::shared::now_utc()).await? == NftIndex::Absent {
            tracing::warn!(
                "badges-sales: no nft index cursor on matic (MARKETPLACE_NFT_INDEX_ENABLED): a mint, accepted bid or trade bought by a relay credits nobody"
            );
        }
    }
    let mut passed = 0;
    for log in Log::ALL {
        passed += super::drain(|| batch(pass, log)).await?;
    }
    Ok(passed)
}

pub(crate) async fn batch(pass: &Pass, log: Log) -> Result<(u64, bool), sqlx::Error> {
    let mut tx = pass.pool.begin().await?;
    let cursor = lock_cursor(&mut tx, log.source()).await?;
    let now = crate::shared::now_utc();
    // The publication, the page, its goods' item types and the catalogue's
    // wait from one snapshot; the awards re-read each wallet's progress in
    // `tx`.
    let mut snap = catalogue::read_snapshot(&pass.pool).await?;
    let Some(until) = published(&mut snap, log, now).await? else {
        tx.rollback().await?;
        return Ok((0, false));
    };
    let Some((block, log_index)) = cursor else {
        drop(snap);
        init_cursor(&mut tx, log.source(), until, i32::MAX).await?;
        tx.commit().await?;
        return Ok((0, false));
    };
    super::report_lag(log.source(), until - block);
    let limit = pass.batch();
    let mut rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(log.rows_sql()))
        .bind(block)
        .bind(log_index)
        .bind(until)
        .bind(limit)
        .fetch_all(&mut *snap)
        .await?;
    if log == Log::Trade {
        for row in &mut rows {
            row.paid = trade_paid(row);
        }
    }
    if rows.is_empty() {
        tx.rollback().await?;
        return Ok((0, false));
    }
    let wait = ItemWait::read(&mut snap, "matic", super::POLYGON_CHAIN, now.and_utc()).await?;
    // (buyer, tx key, sale time, badges)
    let mut sales: Vec<(String, String, i64, Vec<&'static str>)> = Vec::new();
    let goods: Vec<Good> = if log == Log::Trade {
        rows.iter().flat_map(trade).map(|(_, g)| g).collect()
    } else {
        Vec::new()
    };
    let traded = trade_item_types(&mut snap, &goods).await?;
    let bought: Vec<_> = rows.iter().map(|r| purchases(log, r, &traded)).collect();
    // The paid purchases a relay made, resolved against the nft index's
    // transfers in this snapshot (a free one credits nobody either way, and
    // so does a relayed accepted bid, which is never probed).
    let probes: Vec<(Probe, Option<String>)> = rows
        .iter()
        .zip(&bought)
        .filter(|(r, _)| r.paid && !r.bid)
        .flat_map(|(r, (b, _))| {
            b.iter().filter_map(|(buyer, _, moved)| {
                let moved = moved.as_ref().filter(|_| is_relay(buyer))?;
                let probe = (r.block_number, r.log_index, buyer.clone(), moved.clone());
                Some((probe, purchase_tx(r)))
            })
        })
        .collect();
    let nft = match log {
        _ if probes.is_empty() => NftIndex::At(None),
        // `Log::Order` reads the nft index itself.
        Log::Order => NftIndex::At(Some(until)),
        Log::Sale | Log::Trade => nft_index(&mut snap, now).await?,
    };
    let forwarded = forwards(&mut snap, &probes, nft, log != Log::Order).await?;
    drop(snap);
    let mut passed = 0;
    // (block, log index) of the relay purchases that aged out while their
    // forward was pending, recorded once the batch commits.
    let mut expired: Vec<(i64, i32)> = Vec::new();
    for (row, (raw, untyped)) in rows.iter().zip(&bought) {
        let at = chrono::DateTime::from_timestamp(row.block_time, 0)
            .map(|t| t.naive_utc())
            .unwrap_or(now);
        // A free sale or one too old for a badge credits nobody, so it never
        // waits for its item.
        let credits = row.paid && !pass.too_old(at, now);
        // A relay's purchase counts for the wallet it forwarded the token
        // to, and for nobody when it kept it; one whose forward is not
        // indexed yet credits nobody now and, when it would earn a badge,
        // holds the cursor below.
        let mut buys: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut forward_pending = false;
        let mut unmirrored = *untyped;
        for (buyer, types, moved) in raw {
            let buyer = if is_relay(buyer) {
                let forward = moved.as_ref().and_then(|m| {
                    forwarded.get(&(row.block_number, row.log_index, buyer.clone(), m.clone()))
                });
                match forward {
                    Some(Forward::To(to)) => to.clone(),
                    Some(Forward::Pending) => {
                        forward_pending |= !types.is_empty();
                        unmirrored |= log != Log::Trade && types.is_empty();
                        continue;
                    }
                    // `None`: a relayed accepted bid, never probed.
                    Some(Forward::Held) | None => continue,
                }
            } else {
                buyer.clone()
            };
            unmirrored |= log != Log::Trade && types.is_empty();
            buys.entry(buyer).or_default().extend(types.iter().cloned());
        }
        let has_goods = !buys.is_empty() || forward_pending;
        let decision = match wait {
            // Under the mirrors, a sale that credits and whose item they lack
            // waits until a complete items pass an hour after it.
            ItemWait::Mirror(items_pass) => {
                if unmirrored && credits {
                    if item_pass_after(items_pass, row.block_time) {
                        tracing::debug!(
                            source = log.source(),
                            block = row.block_number,
                            log = row.log_index,
                            "sale of an item the mirror never held: passed"
                        );
                        Waited::Describe
                    } else {
                        Waited::Hold
                    }
                } else {
                    Waited::Describe
                }
            }
            // On a network the collections index owns, every sale with a
            // good waits for the publication over its block: an item row
            // read before then may be a rewound branch's.
            ItemWait::Index(_) if (unmirrored || has_goods) && credits => wait.decide(
                false,
                !unmirrored,
                row.block_number,
                row.block_time,
                now.and_utc().timestamp(),
            ),
            ItemWait::Index(_) => Waited::Describe,
        };
        match decision {
            Waited::Hold => {
                tracing::debug!(
                    source = log.source(),
                    block = row.block_number,
                    log = row.log_index,
                    "sale of an item the catalogue does not describe yet: held"
                );
                break;
            }
            Waited::Describe => {}
        }
        if forward_pending && credits {
            tracing::debug!(
                source = log.source(),
                block = row.block_number,
                log = row.log_index,
                "relay purchase whose forward the nft index has not published yet: held"
            );
            break;
        }
        if forward_pending && row.paid {
            // It grew older than `max_event_age` while it waited for the nft
            // index: passed, crediting nobody.
            expired.push((row.block_number, row.log_index));
        }
        passed += 1;
        if !credits {
            continue;
        }
        for (buyer, types) in buys {
            let mut badges: Vec<&'static str> = types.iter().map(|t| badge_of(t)).collect();
            badges.sort();
            badges.dedup();
            if badges.is_empty() {
                continue;
            }
            sales.push((
                buyer.to_ascii_lowercase(),
                row.tx_hash.to_ascii_lowercase(),
                row.block_time.saturating_mul(1000),
                badges,
            ));
        }
    }
    let Some(last) = rows[..passed].last().map(|r| (r.block_number, r.log_index)) else {
        tx.rollback().await?;
        return Ok((0, false));
    };
    let addresses: Vec<String> = sales
        .iter()
        .map(|s| s.0.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let done = completed(&mut tx, &addresses).await?;
    let notify = Some(pass.asset_base.as_str());
    for (buyer, tx_hash, sale_at, badges) in &sales {
        let Ok(address) = Address::parse(buyer) else {
            continue;
        };
        for badge in badges {
            if done.contains(&(buyer.clone(), badge.to_string())) {
                continue;
            }
            award(&mut tx, &address, badge, notify, |p| {
                ev::buyer(p, badge, tx_hash, *sale_at)
            })
            .await?;
        }
    }
    super::advance(&mut tx, log.source(), last.0, last.1).await?;
    tx.commit().await?;
    super::report_lag(log.source(), until - last.0);
    // Only a committed batch records its expiries, so a retried one does not
    // count them twice.
    for (block, log_index) in expired {
        tracing::warn!(
            source = log.source(),
            block,
            log = log_index,
            "relay purchase aged out before the nft index published its forward: passed without a badge"
        );
        dcl_metrics::counter!("badges_relay_forward_expired_total", "source" => log.source())
            .increment(1);
    }
    Ok((
        passed as u64,
        passed == rows.len() && crate::casts::len_i64(rows.len()) == limit,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(signer: &str, caller: &str, assets: Value) -> Row {
        Row {
            block_number: 1,
            log_index: 0,
            block_time: 0,
            buyer: Some(signer.into()),
            tx_hash: "0x".into(),
            contract_address: None,
            token_id: None,
            assets: Some(assets),
            caller: Some(caller.into()),
            item_types: Vec::new(),
            paid: true,
            bid: false,
        }
    }

    #[test]
    fn a_listing_is_bought_by_its_caller_a_bid_by_its_signer() {
        let listing = row(
            "0xseller",
            "0xBuyer",
            json!({"sent": [{"assetType": 4, "contractAddress": "0xC", "value": "2",
                             "beneficiary": ZERO_ADDRESS}],
                   "received": [{"assetType": 1, "contractAddress": "0xm", "value": "10"}]}),
        );
        assert_eq!(
            trade(&listing),
            vec![("0xbuyer".into(), (4, "0xc".into(), "2".into()))]
        );
        let bid = row(
            "0xbidder",
            "0xowner",
            json!({"sent": [{"assetType": 1, "contractAddress": "0xm", "value": "10"}],
                   "received": [{"assetType": "3", "contractAddress": "0xc", "value": "77"}]}),
        );
        assert_eq!(
            trade(&bid),
            vec![("0xbidder".into(), (3, "0xc".into(), "77".into()))]
        );
        let currency_only = row(
            "0xa",
            "0xb",
            json!({"sent": [{"assetType": 1, "contractAddress": "0xm", "value": "1"}]}),
        );
        assert_eq!(trade(&currency_only), vec![]);
    }

    #[test]
    fn each_good_is_bought_by_its_beneficiary() {
        // a credits purchase: the CreditsManager calls, the goods go to each beneficiary
        let listing = row(
            "0xseller",
            "0xcredits",
            json!({"sent": [
                       {"assetType": "4", "contractAddress": "0xc", "value": "2", "beneficiary": "0xAlice"},
                       {"assetType": "3", "contractAddress": "0xc", "value": "9", "beneficiary": "0xbob"},
                       {"assetType": "4", "contractAddress": "0xc", "value": "5", "beneficiary": ZERO_ADDRESS}],
                   "received": [{"assetType": 1, "contractAddress": "0xm", "value": "10",
                                 "beneficiary": "0xseller"}]}),
        );
        assert_eq!(
            trade(&listing),
            vec![
                ("0xalice".into(), (4, "0xc".into(), "2".into())),
                ("0xbob".into(), (3, "0xc".into(), "9".into())),
                ("0xcredits".into(), (4, "0xc".into(), "5".into())),
            ]
        );
        let bid = row(
            "0xbidder",
            "0xowner",
            json!({"sent": [{"assetType": 1, "contractAddress": "0xm", "value": "10"}],
                   "received": [{"assetType": "3", "contractAddress": "0xc", "value": "77",
                                 "beneficiary": "0xfriend"}]}),
        );
        assert_eq!(
            trade(&bid),
            vec![("0xfriend".into(), (3, "0xc".into(), "77".into()))]
        );
    }

    #[test]
    fn a_trade_pays_with_a_non_zero_payment_opposite_its_goods() {
        let goods = json!([{"assetType": 4, "contractAddress": "0xc", "value": "2"}]);
        let listing =
            |received: Value| row("0xs", "0xb", json!({"sent": goods, "received": received}));
        let bid = |sent: Value| row("0xb", "0xs", json!({"sent": sent, "received": goods}));
        let mana = |v: &str| json!([{"assetType": 1, "contractAddress": "0xm", "value": v}]);
        assert!(trade_paid(&listing(mana("5"))));
        assert!(trade_paid(&bid(mana("5"))));
        assert!(trade_paid(&listing(
            json!([{"assetType": "2", "contractAddress": "0xm", "value": "100"}])
        )));
        assert!(trade_paid(&listing(json!([
            {"assetType": 1, "contractAddress": "0xm", "value": "0"},
            {"assetType": 1, "contractAddress": "0xn", "value": "3"}]))));
        assert!(!trade_paid(&listing(mana("0"))));
        assert!(!trade_paid(&listing(mana("000"))));
        assert!(!trade_paid(&bid(mana("0"))));
        assert!(!trade_paid(&listing(json!([]))));
        // goods for goods: a swap pays nothing
        assert!(!trade_paid(&listing(
            json!([{"assetType": 3, "contractAddress": "0xc", "value": "7"}])
        )));
        // a payment on the goods' own side is not the price of the goods
        let same_side = row(
            "0xs",
            "0xb",
            json!({"sent": [{"assetType": 4, "contractAddress": "0xc", "value": "2"},
                            {"assetType": 1, "contractAddress": "0xm", "value": "5"}],
                   "received": []}),
        );
        assert!(!trade_paid(&same_side));
    }

    #[test]
    fn item_types_pick_the_buyer_badge() {
        assert_eq!(badge_of("emote_v1"), ev::EMOTIONISTA);
        assert_eq!(badge_of("wearable_v2"), ev::FASHIONISTA);
        assert_eq!(badge_of("smart_wearable_v1"), ev::FASHIONISTA);
    }
}
