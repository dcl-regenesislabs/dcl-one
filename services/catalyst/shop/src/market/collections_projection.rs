//! The collections index's projection: `shop.collection_event` and
//! `shop.collection_seed`, folded ([`super::collections_fold`]) into the
//! catalogue rows of `shop.collections` and `shop.items` for one network.
//!
//! The first projection takes the network's tables from the collections
//! mirror (`shop.collection_projection.owned_at`, set in its transaction):
//! from then the projection is their only writer, and the mirror refuses to
//! write the network. Both take the network's advisory lock around the
//! ownership check and the write ([`CATALOGUE_LOCK`]), the mirror shared and
//! the projection exclusive, so a mirror page that read the network as
//! unowned commits before the projection that takes it, and none commits
//! after.
//!
//! The walk projects in the transaction that publishes its fold
//! ([`project_in`], from `CollectionsIndex`'s `ChainIndex::publish`), so
//! the rows, `projected_through` and `folded_block` commit together: a
//! reader never sees the projection stand at a fold that is not published.
//!
//! A projection resumes from `projected_through` using
//! [`collections_fold::resume`]. Replay a collection from creation if its
//! row is missing, an event references a missing item, or stored rows have
//! a NULL in a required field or an unrecognized type. A resumed collection
//! with a matching stamp writes only changed rows. A stamp change, replay
//! or rebuild writes all folded rows. A rewind clears `projected_through`,
//! and the next publication rebuilds the network from the full log in one
//! transaction. Readers see either the previous rows or the rebuilt rows.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use alloy_primitives::U256;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};

use super::chain_walk::{ChainNet, Owner};
use super::collections_fold::{
    self, CollectionRow, EMOTE_V1, ItemRow, Mints, OUTCOMES, Pending, SMART_WEARABLE_V1,
    WEARABLE_V2,
};
use super::collections_index::{
    CollectionEvent, KIND_ADD_ITEM, KIND_COMPLETE, KIND_CREATORSHIP_TRANSFERRED, KIND_ISSUE,
    KIND_OWNERSHIP_TRANSFERRED, KIND_PROXY_CREATED, KIND_RESCUE_ITEM, KIND_SET_APPROVED,
    KIND_SET_EDITABLE, KIND_SET_GLOBAL_MANAGER, KIND_SET_GLOBAL_MINTER, KIND_SET_ITEM_MANAGER,
    KIND_SET_ITEM_MINTER, KIND_UPDATE_ITEM_DATA, Seed,
};
use super::sales_index::STORE_MATIC;
use crate::shared::now_utc;

/// The first key of the catalogue's advisory lock (`pg_advisory_xact_lock`
/// with the network's chain id as the second): `coll`.
pub const CATALOGUE_LOCK: i32 = 0x636f_6c6c;

/// Rows per insert statement.
const ROWS_PER_STATEMENT: usize = 1_000;

/// Recheck even a complete catalogue for rows lost outside the projection.
/// The generation advances in the publication transaction, so a failed
/// audit is due again after rollback, including across a restart.
const RECONCILE_EVERY: i64 = 64;

const KINDS: [&str; 14] = [
    KIND_PROXY_CREATED,
    KIND_ADD_ITEM,
    KIND_RESCUE_ITEM,
    KIND_UPDATE_ITEM_DATA,
    KIND_ISSUE,
    KIND_SET_GLOBAL_MINTER,
    KIND_SET_GLOBAL_MANAGER,
    KIND_SET_ITEM_MINTER,
    KIND_SET_ITEM_MANAGER,
    KIND_SET_APPROVED,
    KIND_SET_EDITABLE,
    KIND_COMPLETE,
    KIND_CREATORSHIP_TRANSFERRED,
    KIND_OWNERSHIP_TRANSFERRED,
];

/// The `shop.collection_event` columns [`event_of`] reads.
macro_rules! event_columns {
    () => {
        "block_number, log_index, block_time, kind, contract_address, item_id::text AS item_id, account, \
         previous_account, flag, amount::text AS amount, max_supply::text AS max_supply, rarity, beneficiary, \
         metadata, content_hash"
    };
}

/// What one projection wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projected {
    /// It folded every walked collection from its creation.
    pub rebuilt: bool,
    /// The collections whose rows it wrote.
    pub collections: usize,
    /// Of those, the ones folded from their creation.
    pub replayed: usize,
    /// Walked collections still waiting for their creation read.
    pub waiting: usize,
    /// Items it left out because the catalogue cannot describe them: an
    /// Ethereum v1 `AddWearable` whose wearable id no static representation
    /// has ([`super::collections_v1`]).
    pub unrepresented: usize,
}

fn event_of(row: &sqlx::postgres::PgRow) -> CollectionEvent {
    let kind: String = row.get("kind");
    CollectionEvent {
        block_number: row.get("block_number"),
        log_index: row.get("log_index"),
        block_time: row.get("block_time"),
        kind: KINDS.iter().copied().find(|k| *k == kind).unwrap_or(""),
        contract_address: row.get("contract_address"),
        item_id: row.get("item_id"),
        account: row.get("account"),
        previous_account: row.get("previous_account"),
        flag: row.get("flag"),
        amount: row.get("amount"),
        max_supply: row.get("max_supply"),
        rarity: row.get("rarity"),
        beneficiary: row.get("beneficiary"),
        metadata: row.get("metadata"),
        content_hash: row.get("content_hash"),
        tx_hash: None,
    }
}

fn u256(s: &str) -> U256 {
    U256::from_str_radix(s, 10).unwrap_or_default()
}

/// Takes the network's catalogue lock for the rest of the transaction:
/// exclusive for the fold, shared for the mirror.
pub async fn lock(conn: &mut PgConnection, net: ChainNet, exclusive: bool) -> sqlx::Result<()> {
    let sql = if exclusive {
        "SELECT pg_advisory_xact_lock($1, $2)"
    } else {
        "SELECT pg_advisory_xact_lock_shared($1, $2)"
    };
    sqlx::query(sql)
        .bind(CATALOGUE_LOCK)
        .bind(net.chain_id_i32())
        .execute(conn)
        .await?;
    Ok(())
}

/// Whether the collections index's fold owns `net`'s catalogue rows.
pub async fn owned(conn: &mut PgConnection, net: ChainNet) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.collection_projection WHERE network = $1 AND owned_at IS NOT NULL)",
    )
    .bind(net.db_name())
    .fetch_one(conn)
    .await
}

/// Folds `net`'s log to `upto` into its catalogue rows, taking them from the
/// mirror if it is the first projection, in one transaction fenced by
/// `owner`. `chain` is the chain the walk reads, which dates the rows it
/// writes ([`write`]). The walk projects through [`project_in`], inside the
/// transaction that publishes the fold.
pub async fn project(
    pool: &PgPool,
    owner: &Owner,
    net: ChainNet,
    chain: i64,
    upto: i64,
) -> anyhow::Result<Projected> {
    let mut tx = pool.begin().await?;
    let out = project_in(&mut tx, net, chain, upto).await?;
    owner.check(&mut tx).await?;
    tx.commit().await?;
    Ok(out)
}

/// [`project`] in the caller's transaction, which fences and commits it: the
/// walk's publication (`chain_walk::mark_folded`), so the rows, the block they
/// stand at (`projected_through`) and the published fold commit together and
/// a reader's snapshot never sees one without the other.
pub async fn project_in(
    conn: &mut PgConnection,
    net: ChainNet,
    chain: i64,
    upto: i64,
) -> anyhow::Result<Projected> {
    lock(&mut *conn, net, true).await?;
    sqlx::query(
        "INSERT INTO shop.collection_projection (network) VALUES ($1) ON CONFLICT DO NOTHING",
    )
    .bind(net.db_name())
    .execute(&mut *conn)
    .await?;
    let (through, pending, generation): (Option<i64>, i32, i64) = sqlx::query_as(
        "SELECT projected_through, pending, generation FROM shop.collection_projection WHERE network = $1 FOR UPDATE",
    )
    .bind(net.db_name())
    .fetch_one(&mut *conn)
    .await?;
    let out = match (net, through) {
        // Ethereum's closed v1 catalogue has a fold of its own.
        (ChainNet::Ethereum, through) => {
            super::collections_v1::project_in(&mut *conn, through, upto).await?
        }
        (_, Some(through)) if through <= upto => {
            // The walk rolls back a waiting publication. A direct projection
            // can persist pending work that needs a seed even on an empty window.
            let reconcile = pending != 0 || generation % RECONCILE_EVERY == 0;
            advance(&mut *conn, net, chain, through, upto, reconcile).await?
        }
        _ => rebuild(&mut *conn, net, chain, upto).await?,
    };
    sqlx::query(
        "UPDATE shop.collection_projection SET owned_at = COALESCE(owned_at, timezone('UTC', now())), \
         projected_through = $2, pending = $3, generation = generation + 1, \
         updated_at = timezone('UTC', now()) WHERE network = $1",
    )
    .bind(net.db_name())
    .bind(upto)
    .bind(crate::market::casts::len_i32(out.waiting)?)
    .execute(&mut *conn)
    .await?;
    super::creator_rail::publish(conn, net, super::creator_rail::Writer::Catalogue).await?;
    Ok(out)
}

/// Hands `net`'s catalogue back to the collections mirror, in one
/// transaction under the exclusive catalogue lock: the network's rows and
/// the mirror's pass markers go, and the ownership is cleared. Every read of
/// the network then waits for the mirror's next complete passes, which
/// rewrite it whole. Run it after the index process stops owning the network
/// (`MARKETPLACE_COLLECTIONS_INDEX_OWNS` without it), or its next fold takes
/// the network again. It does nothing, and answers false, when the index does
/// not own the network.
pub async fn hand_back(pool: &PgPool, net: ChainNet) -> anyhow::Result<bool> {
    // Deleting the network's catalogue rows claims the store-sale Issue
    // fence without waiting (`shop.claim_store_sale_issue_fence`): a hand-back
    // that meets another holder, or a serialization failure, runs its whole
    // transaction again, a bounded number of times.
    let mut attempt = 0;
    loop {
        match hand_back_once(pool, net).await {
            Err(error) if attempt < HAND_BACK_RETRIES && fence_conflict(&error) => {
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_millis(100 * u64::from(attempt)))
                    .await;
            }
            out => return out,
        }
    }
}

/// The whole-transaction retries of [`hand_back`].
const HAND_BACK_RETRIES: u32 = 5;

/// A fence held by another writer (lock_not_available) or a serialization
/// failure: the transaction may run again.
fn fence_conflict(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<sqlx::Error>()
            .and_then(|e| e.as_database_error())
            .and_then(|d| d.code())
            .is_some_and(|code| code == "55P03" || code == "40001")
    })
}

async fn hand_back_once(pool: &PgPool, net: ChainNet) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    lock(&mut tx, net, true).await?;
    // Only while the index owns it: a repeated hand-back (one whose commit
    // went unconfirmed) must not erase what the mirror wrote since.
    if !owned(&mut tx, net).await? {
        return Ok(false);
    }
    if net == ChainNet::Ethereum {
        sqlx::raw_sql("DELETE FROM shop.v1_royalty_item; DELETE FROM shop.v1_royalty_collection")
            .execute(&mut *tx)
            .await?;
    }
    for sql in [
        "DELETE FROM shop.items WHERE network = $1",
        "DELETE FROM shop.collections WHERE network = $1",
        "DELETE FROM shop.mirror_state WHERE network = $1 AND mirror IN ('collections', 'items')",
        "UPDATE shop.collection_projection SET owned_at = NULL, projected_through = NULL, pending = 0, \
         generation = generation + 1, updated_at = timezone('UTC', now()) WHERE network = $1",
    ] {
        sqlx::query(sql)
            .bind(net.db_name())
            .execute(&mut *tx)
            .await?;
    }
    super::creator_rail::publish(&mut tx, net, super::creator_rail::Writer::Catalogue).await?;
    tx.commit().await?;
    Ok(true)
}

/// Clears the block the projection stands at, in the transaction of a
/// rewind: the next fold rebuilds the network's rows.
pub async fn invalidate(conn: &mut PgConnection, net: ChainNet) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE shop.collection_projection SET projected_through = NULL, updated_at = timezone('UTC', now()) \
         WHERE network = $1",
    )
    .bind(net.db_name())
    .execute(conn)
    .await?;
    Ok(())
}

/// Every walked collection from its creation; the network's rows replaced.
async fn rebuild(
    conn: &mut PgConnection,
    net: ChainNet,
    chain: i64,
    upto: i64,
) -> anyhow::Result<Projected> {
    let folded = replay(conn, net, None, upto).await?;
    sqlx::query("DELETE FROM shop.collections WHERE network = $1")
        .bind(net.db_name())
        .execute(&mut *conn)
        .await?;
    write(conn, net, chain, &folded.rows, None).await?;
    Ok(Projected {
        rebuilt: true,
        collections: folded.rows.len(),
        replayed: folded.rows.len(),
        waiting: folded.waiting,
        unrepresented: 0,
    })
}

/// The collections folded, and how many wait for their creation read.
struct Folded {
    rows: Vec<(CollectionRow, Vec<ItemRow>)>,
    waiting: usize,
}

/// Folds `contracts` (every walked collection when `None`) from their
/// creation to `upto`: their events but the mints, the mints of their item
/// minters holding a finite allowance, and their items' mints aggregated.
async fn replay(
    conn: &mut PgConnection,
    net: ChainNet,
    contracts: Option<&[String]>,
    upto: i64,
) -> anyhow::Result<Folded> {
    let all = contracts.is_none();
    let wanted: Vec<String> = contracts.map(<[String]>::to_vec).unwrap_or_default();
    let rows = sqlx::query(concat!(
            "SELECT ",
            event_columns!(),
            " FROM shop.collection_event \
         WHERE network = $1 AND kind <> 'issue' AND block_number <= $2 AND ($3 OR contract_address = ANY($4)) \
         ORDER BY contract_address, block_number, log_index"
        ))
    .bind(net.db_name())
    .bind(upto)
    .bind(all)
    .bind(&wanted)
    .fetch_all(&mut *conn)
    .await?;
    let mut events: BTreeMap<String, Vec<CollectionEvent>> = BTreeMap::new();
    for row in &rows {
        let e = event_of(row);
        events
            .entry(e.contract_address.clone())
            .or_default()
            .push(e);
    }
    // Every collection's events begin at its creation: the mints are read
    // from the oldest one's block on.
    let since = events
        .values()
        .filter_map(|es| es.iter().find(|e| e.kind == KIND_PROXY_CREATED))
        .map(|e| e.block_number)
        .min()
        .unwrap_or(upto + 1);
    let scope: Vec<String> = events.keys().cloned().collect();
    let tracked: Vec<(String, String, String)> = events
        .iter()
        .flat_map(|(c, es)| {
            collections_fold::tracked_minters(es)
                .into_iter()
                .map(move |(item, minter)| (c.clone(), item, minter))
        })
        .collect();
    if !tracked.is_empty() {
        let (cs, rest): (Vec<String>, Vec<(String, String)>) =
            tracked.into_iter().map(|(c, i, m)| (c, (i, m))).unzip();
        let (items, minters): (Vec<String>, Vec<String>) = rest.into_iter().unzip();
        let issues = sqlx::query(concat!(
            "SELECT ",
            event_columns!(),
            " FROM shop.collection_event e \
             JOIN UNNEST($3::text[], $4::text[], $5::text[]) AS t(c, i, m) \
               ON e.contract_address = t.c AND e.item_id = t.i::numeric AND e.account = t.m \
             WHERE e.network = $1 AND e.kind = 'issue' AND e.block_number BETWEEN $6 AND $2"
        ))
        .bind(net.db_name())
        .bind(upto)
        .bind(&cs)
        .bind(&items)
        .bind(&minters)
        .bind(since)
        .fetch_all(&mut *conn)
        .await?;
        for row in &issues {
            let e = event_of(row);
            events
                .entry(e.contract_address.clone())
                .or_default()
                .push(e);
        }
        for es in events.values_mut() {
            es.sort_by_key(|e| (e.block_number, e.log_index));
        }
    }
    let minted = sqlx::query(
        "SELECT contract_address, item_id::text AS item_id, max(amount)::text AS max_issued, \
                max(block_time) FILTER (WHERE account = $5) AS sold_at \
         FROM shop.collection_event \
         WHERE network = $1 AND kind = 'issue' AND block_number BETWEEN $3 AND $2 \
           AND ($4 OR contract_address = ANY($6)) \
         GROUP BY contract_address, item_id",
    )
    .bind(net.db_name())
    .bind(upto)
    .bind(since)
    .bind(all)
    .bind(STORE_MATIC)
    .bind(&scope)
    .fetch_all(&mut *conn)
    .await?;
    let mut mints: HashMap<String, HashMap<U256, Mints>> = HashMap::new();
    for row in &minted {
        let contract: String = row.get("contract_address");
        let item: String = row.get("item_id");
        let max: Option<String> = row.get("max_issued");
        mints.entry(contract).or_default().insert(
            u256(&item),
            Mints {
                max_issued: max.as_deref().map(u256).unwrap_or_default(),
                primary_sold_at: row.get("sold_at"),
            },
        );
    }
    // Only a creation read proven on the walked branch: one of a branch the
    // chain left must not reach the catalogue before the gate undoes it.
    let seeds: HashMap<String, Seed> = sqlx::query(
        "SELECT contract_address, name, symbol, creator, is_approved, is_editable, read_block \
         FROM shop.collection_seed WHERE network = $1 AND contract_address = ANY($2) AND verified",
    )
    .bind(net.db_name())
    .bind(&scope)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| {
        let seed = Seed {
            contract_address: r.get("contract_address"),
            name: r.get("name"),
            symbol: r.get("symbol"),
            creator: r.get("creator"),
            is_approved: r.get("is_approved"),
            is_editable: r.get("is_editable"),
            read_block: r.get("read_block"),
        };
        (seed.contract_address.clone(), seed)
    })
    .collect();
    let none = HashMap::new();
    let mut out = Folded {
        rows: Vec::new(),
        waiting: 0,
    };
    for (contract, es) in &events {
        let minted = mints.get(contract).unwrap_or(&none);
        match collections_fold::fold(contract, es, seeds.get(contract), minted, upto) {
            Ok(rows) => out.rows.push(rows),
            Err(Pending::Seed) => out.waiting += 1,
            // Events of a collection whose creation is past `upto` or was
            // never walked: nothing to project.
            Err(Pending::NotCreated) => {}
        }
    }
    Ok(out)
}

/// Folds the events past `through`, up to `upto`, onto the rows; replays the
/// collections it cannot resume.
async fn advance(
    conn: &mut PgConnection,
    net: ChainNet,
    chain: i64,
    through: i64,
    upto: i64,
    reconcile: bool,
) -> anyhow::Result<Projected> {
    let rows = sqlx::query(concat!(
            "SELECT ",
            event_columns!(),
            " FROM shop.collection_event \
         WHERE network = $1 AND block_number > $2 AND block_number <= $3 ORDER BY block_number, log_index"
        ))
    .bind(net.db_name())
    .bind(through)
    .bind(upto)
    .fetch_all(&mut *conn)
    .await?;
    let mut fresh: BTreeMap<String, Vec<CollectionEvent>> = BTreeMap::new();
    for row in &rows {
        let e = event_of(row);
        fresh.entry(e.contract_address.clone()).or_default().push(e);
    }
    // A complete projection owns every creation through its height. Newly
    // created contracts arrive in fresh. If they have no row, the load
    // below falls back to replay. The walk rolls back a waiting pass, but
    // a direct projection can persist a pending count. Reconcile it because
    // a late seed can complete the projection without a new event.
    let unprojected: BTreeSet<String> = if reconcile {
        sqlx::query_scalar(
            "SELECT e.contract_address FROM shop.collection_event e \
             WHERE e.network = $1 AND e.kind = 'proxy_created' AND e.block_number <= $2 \
               AND NOT EXISTS (SELECT 1 FROM shop.collections c \
                               WHERE c.network = $1 AND c.contract_address = e.contract_address)",
        )
        .bind(net.db_name())
        .bind(upto)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect()
    } else {
        BTreeSet::new()
    };
    let touched: Vec<String> = fresh
        .keys()
        .filter(|c| !unprojected.contains(*c))
        .cloned()
        .collect();
    let stamp = Stamp::of(net, chain)?;
    let mut stored = load(conn, net, &touched, stamp).await?;
    let mut written = Vec::new();
    // Only resumed rows with a matching stamp may skip writes. Replays
    // and stamp changes always write every row.
    let mut changes = HashMap::new();
    let mut again: Vec<String> = unprojected.into_iter().collect();
    for contract in touched {
        let Some(Stored {
            collection,
            items,
            stamped,
        }) = stored.remove(&contract)
        else {
            // The window discovers new creations here between audits.
            // Replay them and any touched contract with unusable rows.
            again.push(contract);
            continue;
        };
        // A different stamp requires every row. Retain a comparison copy
        // only when this collection can skip writes.
        let before = stamped.then(|| (collection.clone(), items.clone()));
        match collections_fold::resume(collection, items, &fresh[&contract]) {
            Ok(rows) => {
                if let Some(before) = before {
                    changes.insert(contract, changed(&before, &rows));
                }
                written.push(rows);
            }
            Err(collections_fold::NeedsReplay) => again.push(contract),
        }
    }
    let mut out = Projected {
        collections: written.len(),
        ..Default::default()
    };
    if !again.is_empty() {
        let folded = replay(conn, net, Some(&again), upto).await?;
        out.replayed = folded.rows.len();
        out.collections += folded.rows.len();
        out.waiting = folded.waiting;
        written.extend(folded.rows);
    }
    let contracts: Vec<&str> = written
        .iter()
        .map(|(c, _)| c.contract_address.as_str())
        .collect();
    // The prune keeps every row of `written`; only what changed is upserted.
    let mut upserts = Upserts::default();
    for (collection, items) in &written {
        let change = changes.get(&collection.contract_address);
        if change.is_none_or(|delta| delta.collection) {
            upserts.collections.push(collection);
        }
        for item in items {
            if change.is_none_or(|delta| delta.items.contains(&item.item_id)) {
                upserts.items.push((&collection.contract_address, item));
            }
        }
    }
    write_upserting(conn, net, chain, &written, &upserts, Some(&contracts)).await?;
    Ok(out)
}

/// Rows to upsert in a resumed collection, independent of iteration order.
struct Delta {
    collection: bool,
    items: HashSet<U256>,
}

fn changed(before: &(CollectionRow, Vec<ItemRow>), after: &(CollectionRow, Vec<ItemRow>)) -> Delta {
    let was: HashMap<U256, &ItemRow> = before.1.iter().map(|i| (i.item_id, i)).collect();
    Delta {
        collection: before.0 != after.0,
        items: after
            .1
            .iter()
            .filter(|i| was.get(&i.item_id) != Some(i))
            .map(|i| i.item_id)
            .collect(),
    }
}

/// The chain a write dates its rows with ([`write`]): the walked chain, and
/// whether it is a testnet proof.
#[derive(Clone, Copy)]
struct Stamp {
    chain_id: i32,
    verified: bool,
}

impl Stamp {
    fn of(net: ChainNet, chain: i64) -> anyhow::Result<Self> {
        Ok(Self {
            chain_id: crate::market::casts::to_i32(chain)?,
            verified: chain != net.chain_id(),
        })
    }
}

/// A collection's stored rows, as the fold reads them back.
struct Stored {
    collection: CollectionRow,
    items: Vec<ItemRow>,
    /// Every row carries the chain and testnet proof of this write.
    stamped: bool,
}

/// What a write upserts. The rows it keeps are another list: an unchanged
/// row is kept and not upserted.
#[derive(Default)]
struct Upserts<'a> {
    collections: Vec<&'a CollectionRow>,
    items: Vec<(&'a str, &'a ItemRow)>,
}

impl<'a> Upserts<'a> {
    fn all(rows: &'a [(CollectionRow, Vec<ItemRow>)]) -> Self {
        Self {
            collections: rows.iter().map(|(c, _)| c).collect(),
            items: rows
                .iter()
                .flat_map(|(c, items)| items.iter().map(|i| (c.contract_address.as_str(), i)))
                .collect(),
        }
    }
}

/// Load only contracts whose stored values the fold can represent exactly.
/// A missing field or unrecognised kind would compare equal to its fallback.
/// Leave that contract for replay so the event log supplies the actual value.
async fn load(
    conn: &mut PgConnection,
    net: ChainNet,
    contracts: &[String],
    stamp: Stamp,
) -> anyhow::Result<HashMap<String, Stored>> {
    if contracts.is_empty() {
        return Ok(HashMap::new());
    }
    let stamped = |r: &sqlx::postgres::PgRow| {
        r.get::<i32, _>("chain_id") == stamp.chain_id
            && r.get::<bool, _>("testnet_verified") == stamp.verified
    };
    let mut out: HashMap<String, Stored> = HashMap::new();
    for r in sqlx::query(
        "SELECT contract_address, name, symbol, creator, owner, urn, is_completed, is_approved, is_editable, \
                items_count, minters, managers, search_is_store_minter, search_text, created_at, updated_at, \
                reviewed_at, first_listed_at, chain_id, testnet_verified \
         FROM shop.collections WHERE network = $1 AND contract_address = ANY($2)",
    )
    .bind(net.db_name())
    .bind(contracts)
    .fetch_all(&mut *conn)
    .await?
    {
        let (Some(symbol), Some(search_text)) = (
            r.get::<Option<String>, _>("symbol"),
            r.get::<Option<String>, _>("search_text"),
        ) else {
            continue;
        };
        let c = CollectionRow {
            contract_address: r.get("contract_address"),
            name: r.get("name"),
            symbol,
            creator: r.get("creator"),
            owner: r.get("owner"),
            urn: r.get("urn"),
            is_completed: r.get("is_completed"),
            is_approved: r.get("is_approved"),
            is_editable: r.get("is_editable"),
            items_count: r.get("items_count"),
            minters: r.get("minters"),
            managers: r.get("managers"),
            search_is_store_minter: r.get("search_is_store_minter"),
            search_text,
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
            reviewed_at: r.get("reviewed_at"),
            first_listed_at: r.get("first_listed_at"),
        };
        out.insert(
            c.contract_address.clone(),
            Stored {
                collection: c,
                items: Vec::new(),
                stamped: stamped(&r),
            },
        );
    }
    for r in sqlx::query(
        "SELECT contract_address, item_id::text AS item_id, item_type, urn, creator, beneficiary, rarity, \
                total_supply::text AS total_supply, max_supply::text AS max_supply, price::text AS price, available::text AS available, image, is_smart, name, \
                description, category, body_shapes, emote_loop, emote_has_sound, emote_has_geometry, \
                emote_outcome_type, minters, minter_allowances::text[] AS minter_allowances, \
                search_is_store_minter, search_is_collection_approved, search_text, created_at, updated_at, \
                reviewed_at, sold_at, first_listed_at, content_hash, chain_id, testnet_verified \
         FROM shop.items WHERE network = $1 AND contract_address = ANY($2) ORDER BY contract_address, item_id",
    )
    .bind(net.db_name())
    .bind(contracts)
    .fetch_all(&mut *conn)
    .await?
    {
        let contract: String = r.get("contract_address");
        let Some(stored) = out.get_mut(&contract) else {
            continue;
        };
        let raw_type: &str = r.get("item_type");
        let raw_outcome: Option<&str> = r.get("emote_outcome_type");
        let (Some(item_type), Some(beneficiary), Some(image), Some(description), Some(search_text)) = (
            [WEARABLE_V2, SMART_WEARABLE_V1, EMOTE_V1].into_iter().find(|t| *t == raw_type),
            r.get::<Option<String>, _>("beneficiary"),
            r.get::<Option<String>, _>("image"),
            r.get::<Option<String>, _>("description"),
            r.get::<Option<String>, _>("search_text"),
        ) else {
            out.remove(&contract);
            continue;
        };
        let emote_outcome_type = raw_outcome.and_then(|value|
            OUTCOMES.iter().find(|(_, name)| *name == value).map(|(_, name)| *name)
        );
        if raw_outcome != emote_outcome_type {
            out.remove(&contract);
            continue;
        }
        stored.stamped &= stamped(&r);
        let allowances: Vec<String> = r.get("minter_allowances");
        stored.items.push(ItemRow {
            item_id: u256(&r.get::<String, _>("item_id")),
            item_type,
            urn: r.get("urn"),
            creator: r.get("creator"),
            beneficiary,
            rarity: r.get("rarity"),
            total_supply: u256(&r.get::<String, _>("total_supply")),
            max_supply: u256(&r.get::<String, _>("max_supply")),
            available: u256(&r.get::<String, _>("available")),
            price: u256(&r.get::<String, _>("price")),
            image,
            name: r.get("name"),
            description,
            category: r.get("category"),
            body_shapes: r.get("body_shapes"),
            is_smart: r.get("is_smart"),
            emote_loop: r.get("emote_loop"),
            emote_has_sound: r.get("emote_has_sound"),
            emote_has_geometry: r.get("emote_has_geometry"),
            emote_outcome_type,
            minters: r.get("minters"),
            minter_allowances: allowances.iter().map(|a| u256(a)).collect(),
            search_is_store_minter: r.get("search_is_store_minter"),
            search_is_collection_approved: r.get("search_is_collection_approved"),
            search_text,
            created_at: r.get("created_at"),
            updated_at: r.get("updated_at"),
            reviewed_at: r.get("reviewed_at"),
            sold_at: r.get("sold_at"),
            first_listed_at: r.get("first_listed_at"),
            content_hash: r.get("content_hash"),
        });
    }
    Ok(out)
}

fn collection_record(c: &CollectionRow) -> Value {
    json!({
        "contract_address": c.contract_address, "name": c.name, "symbol": c.symbol, "creator": c.creator,
        "owner": c.owner, "urn": c.urn, "is_completed": c.is_completed, "is_approved": c.is_approved,
        "is_editable": c.is_editable, "items_count": c.items_count, "minters": c.minters, "managers": c.managers,
        "search_is_store_minter": c.search_is_store_minter, "search_text": c.search_text,
        "created_at": c.created_at, "updated_at": c.updated_at, "reviewed_at": c.reviewed_at,
        "first_listed_at": c.first_listed_at,
    })
}

fn item_record(contract: &str, i: &ItemRow) -> Value {
    json!({
        "contract_address": contract, "item_id": i.item_id.to_string(), "item_type": i.item_type, "urn": i.urn,
        "creator": i.creator, "beneficiary": i.beneficiary, "rarity": i.rarity,
        "total_supply": i.total_supply.to_string(), "max_supply": i.max_supply.to_string(),
        "available": i.available.to_string(), "price": i.price.to_string(), "image": i.image, "name": i.name,
        "description": i.description, "category": i.category, "body_shapes": i.body_shapes, "is_smart": i.is_smart,
        "emote_loop": i.emote_loop, "emote_has_sound": i.emote_has_sound, "emote_has_geometry": i.emote_has_geometry,
        "emote_outcome_type": i.emote_outcome_type, "search_is_store_minter": i.search_is_store_minter,
        "search_is_collection_approved": i.search_is_collection_approved, "created_at": i.created_at,
        "updated_at": i.updated_at, "reviewed_at": i.reviewed_at, "sold_at": i.sold_at,
        "first_listed_at": i.first_listed_at, "search_text": i.search_text, "minters": i.minters,
        "minter_allowances": i.minter_allowances.iter().map(U256::to_string).collect::<Vec<_>>(),
        "content_hash": i.content_hash,
    })
}

/// Replace the items of the given contracts, or the whole network on rebuild,
/// upserting every row of `rows` and stamping each with the write's
/// `mirrored_at`: a rebuild, and the Ethereum fold, whose v1 royalty
/// catalogue keeps only the rows stamped inside its write.
/// Retained keys use UPDATE so readers tracking item type see only real changes.
/// Rows carry the walked chain: off the network's mainnet chain the walk is the
/// testnet proof the readers ask for, as a pinned mirror pass is
/// ([`super::mirrors`]).
pub(super) async fn write(
    conn: &mut PgConnection,
    net: ChainNet,
    chain: i64,
    rows: &[(CollectionRow, Vec<ItemRow>)],
    contracts: Option<&[&str]>,
) -> anyhow::Result<()> {
    write_upserting(conn, net, chain, rows, &Upserts::all(rows), contracts).await
}

/// [`write`], upserting only `upserts`. `rows` stays the whole list of the
/// rows to keep: the items of the given contracts it lacks are deleted, and
/// a row it holds that `upserts` does not is kept as it stands, `mirrored_at`
/// included. A resume ([`advance`]) upserts only the rows its events change.
async fn write_upserting(
    conn: &mut PgConnection,
    net: ChainNet,
    chain: i64,
    rows: &[(CollectionRow, Vec<ItemRow>)],
    upserts: &Upserts<'_>,
    contracts: Option<&[&str]>,
) -> anyhow::Result<()> {
    if rows.is_empty() && contracts.is_some() {
        return Ok(());
    }
    let Stamp { chain_id, verified } = Stamp::of(net, chain)?;
    let mirrored_at = now_utc();
    for chunk in upserts.collections.chunks(ROWS_PER_STATEMENT) {
        let records = chunk.iter().map(|c| collection_record(c)).collect();
        sqlx::query(
            "INSERT INTO shop.collections \
                 (network, contract_address, chain_id, name, symbol, creator, owner, urn, is_completed, is_approved, \
                  is_editable, items_count, minters, managers, search_is_store_minter, search_text, created_at, \
                  updated_at, reviewed_at, first_listed_at, mirrored_at, testnet_verified) \
             SELECT $1, r.contract_address, $2, r.name, r.symbol, r.creator, r.owner, r.urn, r.is_completed, \
                    r.is_approved, r.is_editable, r.items_count, r.minters, r.managers, r.search_is_store_minter, \
                    r.search_text, r.created_at, r.updated_at, r.reviewed_at, r.first_listed_at, $3, $5 \
             FROM jsonb_to_recordset($4) AS r(contract_address text, name text, symbol text, creator text, \
                  owner text, urn text, is_completed boolean, is_approved boolean, is_editable boolean, \
                  items_count integer, minters text[], managers text[], search_is_store_minter boolean, \
                  search_text text, created_at bigint, updated_at bigint, reviewed_at bigint, first_listed_at bigint) \
             ON CONFLICT (network, contract_address) DO UPDATE SET \
                 testnet_verified = EXCLUDED.testnet_verified, chain_id = EXCLUDED.chain_id, \
                 name = EXCLUDED.name, symbol = EXCLUDED.symbol, \
                 creator = EXCLUDED.creator, owner = EXCLUDED.owner, urn = EXCLUDED.urn, \
                 is_completed = EXCLUDED.is_completed, is_approved = EXCLUDED.is_approved, \
                 is_editable = EXCLUDED.is_editable, items_count = EXCLUDED.items_count, \
                 minters = EXCLUDED.minters, managers = EXCLUDED.managers, \
                 search_is_store_minter = EXCLUDED.search_is_store_minter, search_text = EXCLUDED.search_text, \
                 created_at = EXCLUDED.created_at, updated_at = EXCLUDED.updated_at, \
                 reviewed_at = EXCLUDED.reviewed_at, first_listed_at = EXCLUDED.first_listed_at, \
                 mirrored_at = EXCLUDED.mirrored_at",
        )
        .bind(net.db_name())
        .bind(chain_id)
        .bind(mirrored_at)
        .bind(Value::Array(records))
        .bind(verified)
        .execute(&mut *conn)
        .await?;
    }
    // Free removed keys and reassigned URNs before any chunk is upserted.
    // The URN is unique even across chunks; the item ID alone cannot prove
    // that an older row can be retained during takeover or replay.
    let mut addresses = Vec::new();
    let mut ids = Vec::new();
    let mut urns = Vec::new();
    for (collection, items) in rows {
        for item in items {
            addresses.push(collection.contract_address.as_str());
            ids.push(item.item_id.to_string());
            urns.push(item.urn.as_str());
        }
    }
    let prune = if contracts.is_some() {
        concat!(
            include_str!("collections_projection_prune_items.sql"),
            " AND i.contract_address=ANY($5::text[])"
        )
    } else {
        include_str!("collections_projection_prune_items.sql")
    };
    let prune = sqlx::query(prune)
        .bind(net.db_name())
        .bind(addresses)
        .bind(ids)
        .bind(urns);
    let prune = match contracts {
        Some(contracts) => prune.bind(contracts),
        None => prune,
    };
    prune.execute(&mut *conn).await?;
    for chunk in upserts.items.chunks(ROWS_PER_STATEMENT) {
        let records = chunk
            .iter()
            .map(|(contract, i)| item_record(contract, i))
            .collect();
        sqlx::query(include_str!("collections_projection_upsert_items.sql"))
            .bind(net.db_name())
            .bind(chain_id)
            .bind(mirrored_at)
            .bind(Value::Array(records))
            .bind(verified)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain_index::rpc::RpcLog;
    use crate::market::chain_walk::{self, IndexSettings};
    use crate::market::collections_index::{self, CollectionsIndex};
    use crate::market::graph::Network;
    use crate::market::mirrors;

    const CREATED: &str = "0x5f255679f7192bae8440746311757c4a5f752107";
    const MIRRORED_ONLY: &str = "0x00000000000000000000000000000000000000ee";
    const NET: ChainNet = ChainNet::Matic;

    /// The walk's real fixture, as rows of the log.
    fn logged() -> Vec<CollectionEvent> {
        let logs: Vec<RpcLog> = serde_json::from_str(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/services/catalyst/tests/fixtures/shop/collections-polygon-logs.json"
        )))
        .unwrap();
        logs.iter()
            .filter_map(|l| {
                let block = chain_walk::log_position(l).0;
                collections_index::decode_log(collections_index::POLYGON, l, 1_600_000_000 + block)
                    .unwrap()
            })
            .collect()
    }

    async fn seed_token(pool: &PgPool) -> collections_index::ReadsToken {
        collections_index::reads_token(pool, NET).await.unwrap()
    }

    /// The hash of the walk's block the creation reads are taken at.
    const WALKED: &str = "0x00000000000000000000000000000000000000000000000000000000000000aa";

    /// Writes `seeds` as the gate does: taken at the walk's block, proven
    /// (`verified`), the only ones a projection takes.
    async fn proven(pool: &PgPool, seeds: &[Seed]) {
        collections_index::write_seeds(pool, NET, seeds, WALKED, seed_token(pool).await)
            .await
            .unwrap();
    }

    fn seed() -> Seed {
        Seed {
            contract_address: CREATED.into(),
            name: "World Track Memorabilia".into(),
            symbol: "DCL-WRLDTRCKMMRBL".into(),
            creator: "0x23be90335e79d3245615985d91f69814f98a0fab".into(),
            is_approved: true,
            is_editable: true,
            read_block: 97_700_000,
        }
    }

    /// A database holding the log of the fixture up to `upto`, the
    /// collection's creation read when `seeded`, the mirror's copy of a
    /// collection the log does not have, and the walk's projection owner.
    async fn setup(seeded: bool) -> Option<(PgPool, Owner)> {
        let pool = crate::db::scratch::isolated_pool(4).await?;
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &logged())
            .await
            .unwrap();
        drop(conn);
        if seeded {
            proven(&pool, &[seed()]).await;
        }
        mirrors::collections::upsert(
            &pool,
            Network::Matic,
            137,
            false,
            &[mirrors::collections::fixture(
                MIRRORED_ONLY,
                "Mirror",
                "0xc",
                true,
            )],
        )
        .await
        .unwrap();
        let ix = CollectionsIndex::on(collections_index::POLYGON, true);
        let owner = chain_walk::test_owner(&pool, &ix, &IndexSettings::default()).await;
        Some((pool, owner))
    }

    async fn catalogue(pool: &PgPool) -> (Vec<String>, Vec<String>) {
        let collections: Vec<String> = sqlx::query_scalar(
            "SELECT row(contract_address, name, symbol, creator, owner, urn, is_completed, is_approved, is_editable, \
                        items_count, minters, managers, search_is_store_minter, search_text, created_at, updated_at, \
                        reviewed_at, first_listed_at, chain_id, testnet_verified)::text \
             FROM shop.collections WHERE network = 'matic' ORDER BY contract_address",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        let items: Vec<String> = sqlx::query_scalar(
            "SELECT row(contract_address, item_id, item_type, urn, creator, beneficiary, rarity, total_supply, \
                        max_supply, available, price, image, name, description, category, body_shapes, is_smart, \
                        emote_loop, emote_has_sound, emote_has_geometry, emote_outcome_type, search_is_store_minter, \
                        search_is_collection_approved, created_at, updated_at, reviewed_at, sold_at, \
                        first_listed_at, search_text, minters, minter_allowances, content_hash, chain_id, testnet_verified)::text \
             FROM shop.items WHERE network = 'matic' ORDER BY contract_address, item_id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        (collections, items)
    }

    async fn marker(pool: &PgPool) -> (bool, Option<i64>) {
        sqlx::query_as(
            "SELECT owned_at IS NOT NULL, projected_through FROM shop.collection_projection WHERE network = 'matic'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// The first projection takes the network: the mirror's rows go, the
    /// log's collection and items are written, and the marker records it.
    #[tokio::test]
    async fn the_first_projection_takes_the_network_from_the_mirror() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        let out = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!(
            out,
            Projected {
                rebuilt: true,
                collections: 1,
                replayed: 1,
                waiting: 0,
                unrepresented: 0,
            }
        );
        assert_eq!(marker(&pool).await, (true, Some(97_895_000)));
        let (name, approved, completed, items): (String, bool, bool, i32) = sqlx::query_as(
            "SELECT name, is_approved, is_completed, items_count FROM shop.collections WHERE network = 'matic'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (name.as_str(), approved, completed, items),
            ("World Track Memorabilia", true, true, 2)
        );
        let supply: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT item_id::text, total_supply::text, available::text FROM shop.items WHERE network = 'matic' ORDER BY item_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            supply,
            vec![
                ("0".into(), "3".into(), "997".into()),
                ("1".into(), "2".into(), "98".into())
            ]
        );
    }

    /// Whether `e`'s chain holds lock_not_available: a fence another writer
    /// holds.
    fn fence_held(e: &anyhow::Error) -> bool {
        e.chain().any(|c| {
            c.downcast_ref::<sqlx::Error>()
                .and_then(|e| e.as_database_error())
                .and_then(|d| d.code())
                .is_some_and(|code| code == "55P03")
        })
    }

    async fn matic_rows(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT contract_address::text FROM shop.collections WHERE network = 'matic' ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// The publication's projection writes a catalogue row on matic/137,
    /// which claims the store-sale Issue fence without waiting: while another
    /// writer holds it the projection fails at once and writes nothing; the
    /// next one, from the same block, projects.
    #[tokio::test]
    async fn a_projection_retries_past_a_held_store_fence() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        let ownership = || async {
            sqlx::query_as::<_, (bool, Option<i64>)>(
                "SELECT owned_at IS NOT NULL, projected_through FROM shop.collection_projection WHERE network = 'matic'",
            )
            .fetch_optional(&pool)
            .await
            .unwrap()
        };
        let before = (ownership().await, matic_rows(&pool).await);
        assert_eq!(before.1, vec![MIRRORED_ONLY.to_string()]);
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
            .execute(&mut *held)
            .await
            .unwrap();
        let err = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap_err();
        assert!(fence_held(&err), "{err:#}");
        assert_eq!((ownership().await, matic_rows(&pool).await), before);
        held.commit().await.unwrap();
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!(marker(&pool).await, (true, Some(97_895_000)));
        assert_eq!(matic_rows(&pool).await, vec![CREATED.to_string()]);
    }

    /// A hand-back deletes the network's catalogue rows, which claims the
    /// store-sale Issue fence without waiting. Met by another holder, it runs
    /// its whole transaction again: a holder that commits within its retries
    /// lets it through; one that holds past them makes it fail, with the
    /// rows and the ownership as they were.
    #[tokio::test]
    async fn a_hand_back_retries_past_a_held_store_fence() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let claim = || async {
            let mut held = pool.begin().await.unwrap();
            sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
                .execute(&mut *held)
                .await
                .unwrap();
            held
        };
        // Held past every retry: the hand-back fails and changes nothing.
        let held = claim().await;
        let err = hand_back(&pool, NET).await.unwrap_err();
        assert!(fence_held(&err), "{err:#}");
        assert_eq!(marker(&pool).await, (true, Some(97_895_000)));
        assert_eq!(matic_rows(&pool).await, vec![CREATED.to_string()]);
        held.commit().await.unwrap();
        // Released while it retries: the hand-back goes through.
        let held = claim().await;
        let release = async {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            held.commit().await.unwrap();
        };
        let (handed, ()) = tokio::join!(hand_back(&pool, NET), release);
        assert!(handed.unwrap());
        assert_eq!(marker(&pool).await, (false, None));
        assert!(matic_rows(&pool).await.is_empty());
    }

    /// Once the index owns the network, a rebuild writes each item's
    /// on-chain content hash, the one its newest `AddItem` or `RescueItem`
    /// logged, so a minted item still reads as published unchanged.
    #[tokio::test]
    async fn a_rebuild_keeps_each_items_content_hash() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        assert!(
            project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
                .await
                .unwrap()
                .rebuilt
        );
        let logged: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT DISTINCT ON (item_id) item_id::text, content_hash FROM shop.collection_event \
             WHERE network = 'matic' AND kind IN ('add_item', 'rescue_item') \
             ORDER BY item_id, block_number DESC, log_index DESC",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(logged.iter().all(|(_, hash)| hash.is_some()));
        let written: Vec<(String, Option<String>)> = sqlx::query_as(
            "SELECT item_id::text, content_hash FROM shop.items WHERE network = 'matic' ORDER BY item_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(written, logged);
    }

    /// The walked chain dates the projected rows, not the network's mainnet
    /// one: an Amoy fold writes chain 80002 and the testnet proof the walk
    /// is, so a Sepolia node's catalogue reads what it published.
    #[tokio::test]
    async fn an_amoy_fold_projects_rows_the_sepolia_catalogue_reads() {
        let Some((pool, _owner)) = setup(true).await else {
            return;
        };
        let ix = CollectionsIndex::on(collections_index::AMOY, true);
        let mut tx = pool.begin().await.unwrap();
        chain_walk::ChainIndex::publish(&ix, &mut tx, 97_895_000)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let rows = |table: &'static str, chain: i64| {
            let pool = pool.clone();
            async move {
                sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(format!(
                    "SELECT count(*) FROM shop.{table} c WHERE {}",
                    crate::market::catalogue::membership_sql("c", NET, chain)
                )))
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };
        let amoy = NET.testnet_chain_id();
        assert_eq!(rows("collections", amoy).await, 1);
        assert_eq!(rows("items", amoy).await, 2);
        assert_eq!(rows("collections", NET.chain_id()).await, 0);
        assert_eq!(rows("items", NET.chain_id()).await, 0);
    }

    /// Once the index owns the network, a mirror page for it is not
    /// written; another network's still is.
    #[tokio::test]
    async fn the_mirror_does_not_write_a_network_the_index_owns() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let before = catalogue(&pool).await;
        let page = [mirrors::collections::fixture(
            CREATED,
            "Overwritten",
            "0xc",
            false,
        )];
        assert_eq!(
            mirrors::collections::upsert(&pool, Network::Matic, 137, false, &page)
                .await
                .unwrap(),
            0
        );
        let items = [mirrors::items::fixture(
            CREATED,
            "0",
            "wearable_v2",
            "Overwritten",
        )];
        assert_eq!(
            mirrors::items::upsert(&pool, Network::Matic, 137, false, &items)
                .await
                .unwrap(),
            0
        );
        assert_eq!(catalogue(&pool).await, before);
        assert_eq!(
            mirrors::collections::upsert(&pool, Network::Ethereum, 1, false, &page)
                .await
                .unwrap(),
            1
        );
    }

    /// A projection resumed from the rows writes what a rebuild to the
    /// same block writes, and a rewind makes the next one a rebuild.
    #[tokio::test]
    async fn a_resumed_projection_equals_a_rebuild() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        let first = project(&pool, &owner, NET, NET.chain_id(), 97_751_000)
            .await
            .unwrap();
        assert!(first.rebuilt);
        let second = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!(
            second,
            Projected {
                rebuilt: false,
                collections: 1,
                replayed: 0,
                waiting: 0,
                unrepresented: 0,
            },
            "the mints and minters past 97,751,000 folded onto the rows"
        );
        let resumed = catalogue(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        assert_eq!(marker(&pool).await, (true, None));
        let rebuilt = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert!(rebuilt.rebuilt);
        assert_eq!(catalogue(&pool).await, resumed);
    }

    /// The row versions (`xmin`) of the matic collection and of its items.
    async fn versions(pool: &PgPool) -> (String, Vec<(String, String)>) {
        let collection: String = sqlx::query_scalar(
            "SELECT xmin::text FROM shop.collections WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(CREATED)
        .fetch_one(pool)
        .await
        .unwrap();
        let items: Vec<(String, String)> = sqlx::query_as(
            "SELECT item_id::text, xmin::text FROM shop.items WHERE network = 'matic' ORDER BY item_id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        (collection, items)
    }

    /// `e` moved past the fixture's log, to `block`.
    fn past_the_log(e: &CollectionEvent, block: i64, item: &str) -> CollectionEvent {
        CollectionEvent {
            block_number: block,
            log_index: 0,
            block_time: 1_600_000_000 + block,
            item_id: Some(item.into()),
            tx_hash: None,
            ..e.clone()
        }
    }

    fn item_event(block: i64, kind: &'static str) -> CollectionEvent {
        CollectionEvent {
            block_number: block,
            log_index: 0,
            block_time: 1_600_000_000 + block,
            kind,
            contract_address: CREATED.into(),
            item_id: Some("0".into()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_resume_recovers_unrepresentable_rows_from_the_log() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let expected = catalogue(&pool).await;
        for (block, drift) in (98_000_000..).zip([
            "UPDATE shop.collections SET symbol=NULL WHERE network='matic'",
            "UPDATE shop.collections SET search_text=NULL WHERE network='matic'",
            "UPDATE shop.items SET description=NULL WHERE network='matic' AND item_id=1",
            "UPDATE shop.items SET beneficiary=NULL WHERE network='matic' AND item_id=1",
            "UPDATE shop.items SET search_text=NULL WHERE network='matic' AND item_id=1",
            "UPDATE shop.items SET image=NULL WHERE network='matic' AND item_id=1",
            "UPDATE shop.items SET item_type='wearable_v1' WHERE network='matic' AND item_id=1",
            "UPDATE shop.items SET emote_outcome_type='unknown' WHERE network='matic' AND item_id=1",
        ]) {
            let mut conn = pool.acquire().await.unwrap();
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(drift))
                    .execute(&mut *conn)
                    .await
                    .unwrap()
                    .rows_affected(),
                1
            );
            // A manager change has no catalogue output of its own.
            collections_index::insert_events(
                &mut conn,
                NET,
                &[item_event(block, KIND_SET_ITEM_MANAGER)],
            )
            .await
            .unwrap();
            drop(conn);
            let out = project(&pool, &owner, NET, NET.chain_id(), block)
                .await
                .unwrap();
            assert_eq!(catalogue(&pool).await, expected, "{drift}");
            assert_eq!(out.replayed, 1);
        }
    }

    #[tokio::test]
    async fn a_mismatched_item_stamp_rewrites_the_collection_and_its_siblings() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE shop.items SET testnet_verified=true WHERE network='matic' AND item_id=1",
        )
        .execute(&pool)
        .await
        .unwrap();
        let ((c0, i0), (c1, i1)) =
            resumed_over(&pool, &owner, item_event(98_000_000, KIND_SET_ITEM_MANAGER)).await;
        assert_ne!(c0.0, c1.0);
        assert_eq!(i1.len(), 2);
        assert!(i0.iter().zip(&i1).all(|(a, b)| a.1 != b.1));
    }

    #[tokio::test]
    async fn a_changed_allowance_and_a_pruned_item_leave_the_sibling_untouched() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        for (block, amount) in [(98_000_000, "3"), (98_000_001, "2")] {
            let event = CollectionEvent {
                account: Some("0x00000000000000000000000000000000000c0ffe".into()),
                amount: Some(amount.into()),
                ..item_event(block, KIND_SET_ITEM_MINTER)
            };
            let ((_, before), (_, after)) = resumed_over(&pool, &owner, event).await;
            assert_ne!(before[0].1, after[0].1);
            if amount == "2" {
                assert_eq!(before[0].5, after[0].5, "same minters, new allowance");
            }
            assert_eq!(before[1], after[1]);
        }
        // Unsupported metadata removes item 0 from the published catalogue.
        let rescue = CollectionEvent {
            metadata: Some("unsupported".into()),
            ..item_event(98_000_002, KIND_RESCUE_ITEM)
        };
        let ((_, before), (_, after)) = resumed_over(&pool, &owner, rescue).await;
        assert_eq!(after, before[1..]);
    }

    #[tokio::test]
    async fn a_write_reassigns_urns_across_statement_boundaries() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let chain = NET.chain_id();
        let mut tx = pool.begin().await.unwrap();
        let stored = load(
            &mut tx,
            NET,
            &[CREATED.to_owned()],
            Stamp::of(NET, chain).unwrap(),
        )
        .await
        .unwrap()
        .remove(CREATED)
        .unwrap();
        let mut rows = [(
            stored.collection,
            (0..=ROWS_PER_STATEMENT)
                .map(|n| ItemRow {
                    item_id: U256::from(n),
                    urn: format!("urn:chunk:{n}"),
                    ..stored.items[0].clone()
                })
                .collect::<Vec<_>>(),
        )];
        write(&mut tx, NET, chain, &rows, Some(&[CREATED]))
            .await
            .unwrap();
        let (head, tail) = rows[0].1.split_at_mut(ROWS_PER_STATEMENT);
        std::mem::swap(&mut head[0].urn, &mut tail[0].urn);
        write(&mut tx, NET, chain, &rows, Some(&[CREATED]))
            .await
            .unwrap();
        let actual: Vec<String> = sqlx::query_scalar(
            "SELECT urn FROM shop.items WHERE network='matic' AND contract_address=$1 ORDER BY item_id",
        )
        .bind(CREATED)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            actual,
            rows[0].1.iter().map(|i| i.urn.as_str()).collect::<Vec<_>>()
        );
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn fresh_creations_wait_for_their_seed_and_resume_without_new_events() {
        let Some((pool, owner)) = setup(false).await else {
            return;
        };
        let before = logged().iter().map(|e| e.block_number).min().unwrap() - 1;
        let empty = project(&pool, &owner, NET, NET.chain_id(), before)
            .await
            .unwrap();
        assert!(empty.rebuilt);
        assert_eq!((empty.collections, empty.waiting), (0, 0));
        let upto = 97_895_000;
        let mut tx = pool.begin().await.unwrap();
        let waiting = project_in(&mut tx, NET, NET.chain_id(), upto)
            .await
            .unwrap();
        assert!(!waiting.rebuilt);
        assert_eq!(waiting.waiting, 1);
        // The walk refuses this publication. Retrying the identical height
        // reads the same creation again after the seed arrives.
        tx.rollback().await.unwrap();
        assert_eq!(marker(&pool).await, (true, Some(before)));
        proven(&pool, &[seed()]).await;
        let ready = project(&pool, &owner, NET, NET.chain_id(), upto)
            .await
            .unwrap();
        assert_eq!(
            (ready.rebuilt, ready.replayed, ready.waiting),
            (false, 1, 0)
        );
        let resumed = catalogue(&pool).await;
        assert_eq!(resumed.1.len(), 2);
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        project(&pool, &owner, NET, NET.chain_id(), upto)
            .await
            .unwrap();
        assert_eq!(catalogue(&pool).await, resumed);
    }

    #[tokio::test]
    async fn reconciliation_restores_a_missing_contract_on_an_idle_publication() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        let upto = 97_895_000;
        project(&pool, &owner, NET, NET.chain_id(), upto)
            .await
            .unwrap();
        let original = catalogue(&pool).await;
        sqlx::query("DELETE FROM shop.collections WHERE network='matic' AND contract_address=$1")
            .bind(CREATED)
            .execute(&pool)
            .await
            .unwrap();
        // Even a chain with no new block advances the generation. The first
        // publication built the catalogue at generation one.
        for generation in 1..RECONCILE_EVERY {
            let quiet = project(&pool, &owner, NET, NET.chain_id(), upto)
                .await
                .unwrap();
            assert_eq!(quiet.collections, 0, "generation {generation}");
        }
        assert_eq!(completeness(&pool).await, (0, RECONCILE_EVERY));
        let mut tx = pool.begin().await.unwrap();
        assert_eq!(
            project_in(&mut tx, NET, NET.chain_id(), upto)
                .await
                .unwrap()
                .replayed,
            1
        );
        tx.rollback().await.unwrap();
        let repaired = project(&pool, &owner, NET, NET.chain_id(), upto)
            .await
            .unwrap();
        assert_eq!(repaired.replayed, 1);
        assert_eq!(catalogue(&pool).await, original);
    }

    #[tokio::test]
    async fn a_resume_repairs_a_siblings_stale_urn_before_pruning() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let drift = sqlx::query(
            "UPDATE shop.items SET urn = 'stale' WHERE network = 'matic' AND contract_address = $1 AND item_id = 1",
        )
        .bind(CREATED)
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(drift.rows_affected(), 1);
        let log = logged();
        let issue = log
            .iter()
            .find(|e| e.kind == KIND_ISSUE && e.contract_address == CREATED)
            .unwrap();
        let mint = CollectionEvent {
            amount: Some("50".into()),
            ..past_the_log(issue, 98_000_100, "0")
        };
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &[mint])
            .await
            .unwrap();
        drop(conn);
        let out = project(&pool, &owner, NET, NET.chain_id(), 98_000_100)
            .await
            .unwrap();
        assert!(!out.rebuilt);
        let resumed = catalogue(&pool).await;
        assert_eq!(resumed.1.len(), 2);
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        project(&pool, &owner, NET, NET.chain_id(), 98_000_100)
            .await
            .unwrap();
        assert_eq!(resumed, catalogue(&pool).await);
    }

    /// A resume upserts only the rows its events change: one mint in a
    /// collection of three items rewrites that item, and leaves the other
    /// two items and the collection row as they were (the same row
    /// versions), still there with the same values. The rows equal a
    /// rebuild's.
    #[tokio::test]
    async fn a_resume_rewrites_only_the_rows_its_events_change() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let log = logged();
        let add = log
            .iter()
            .rfind(|e| e.kind == KIND_ADD_ITEM && e.contract_address == CREATED)
            .unwrap();
        let issue = log
            .iter()
            .find(|e| e.kind == KIND_ISSUE && e.contract_address == CREATED)
            .unwrap();
        // A third item, added past the log.
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &[past_the_log(add, 98_000_000, "2")])
            .await
            .unwrap();
        drop(conn);
        project(&pool, &owner, NET, NET.chain_id(), 98_000_000)
            .await
            .unwrap();
        let (_, items) = catalogue(&pool).await;
        assert_eq!(items.len(), 3);
        let before = versions(&pool).await;
        // One mint of item 0.
        let mint = CollectionEvent {
            amount: Some("50".into()),
            ..past_the_log(issue, 98_000_100, "0")
        };
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &[mint])
            .await
            .unwrap();
        drop(conn);
        let out = project(&pool, &owner, NET, NET.chain_id(), 98_000_100)
            .await
            .unwrap();
        assert_eq!(
            out,
            Projected {
                rebuilt: false,
                collections: 1,
                replayed: 0,
                waiting: 0,
                unrepresented: 0,
            }
        );
        let after = versions(&pool).await;
        assert_eq!(after.1.len(), 3);
        assert_eq!(
            after.1[1..],
            before.1[1..],
            "the other items are not rewritten"
        );
        assert_ne!(after.1[0], before.1[0], "the minted item is rewritten");
        assert_eq!(after.0, before.0, "the collection row is not rewritten");
        let (_, resumed) = catalogue(&pool).await;
        assert_eq!(
            resumed[1..],
            items[1..],
            "the other items keep their values"
        );
        let supply: String = sqlx::query_scalar(
            "SELECT total_supply::text FROM shop.items WHERE network = 'matic' AND item_id = 0",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(supply, "50");
        let resumed = catalogue(&pool).await;
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        assert!(
            project(&pool, &owner, NET, NET.chain_id(), 98_000_100)
                .await
                .unwrap()
                .rebuilt
        );
        assert_eq!(catalogue(&pool).await, resumed);
    }

    /// The matic collection's row version and the values its items carry:
    /// (xmin, creator, is_approved, search_is_store_minter, is_editable).
    type Held = (String, String, bool, bool, bool);

    /// Each item's row version and the values it takes from its collection:
    /// (item_id, xmin, creator, search_is_collection_approved,
    /// search_is_store_minter, minters).
    type Carried = Vec<(String, String, String, bool, bool, Vec<String>)>;

    async fn held(pool: &PgPool) -> (Held, Carried) {
        let collection: Held = sqlx::query_as(
            "SELECT xmin::text, creator, is_approved, search_is_store_minter, is_editable \
             FROM shop.collections WHERE network = 'matic' AND contract_address = $1",
        )
        .bind(CREATED)
        .fetch_one(pool)
        .await
        .unwrap();
        let items: Carried = sqlx::query_as(
            "SELECT item_id::text, xmin::text, creator, search_is_collection_approved, search_is_store_minter, \
                    minters \
             FROM shop.items WHERE network = 'matic' ORDER BY item_id",
        )
        .fetch_all(pool)
        .await
        .unwrap();
        (collection, items)
    }

    /// Resumes the projection over `event`, at its block, and checks the
    /// resumed catalogue equals a rebuild at that block. The rows as the
    /// resume left them, before and after.
    async fn resumed_over(
        pool: &PgPool,
        owner: &Owner,
        event: CollectionEvent,
    ) -> ((Held, Carried), (Held, Carried)) {
        let block = event.block_number;
        let before = held(pool).await;
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &[event])
            .await
            .unwrap();
        drop(conn);
        let out = project(pool, owner, NET, NET.chain_id(), block)
            .await
            .unwrap();
        assert_eq!(
            (out.rebuilt, out.collections, out.replayed),
            (false, 1, 0),
            "resumed, not folded again"
        );
        let after = held(pool).await;
        let resumed = catalogue(pool).await;
        let mut conn = pool.acquire().await.unwrap();
        invalidate(&mut conn, NET).await.unwrap();
        drop(conn);
        assert!(
            project(pool, owner, NET, NET.chain_id(), block)
                .await
                .unwrap()
                .rebuilt
        );
        assert_eq!(catalogue(pool).await, resumed, "a rebuild at {block}");
        (before, after)
    }

    /// A collection-level event changes the rows of every item through the
    /// collection: a resume rewrites each item whose carried value changed,
    /// with the new value, and the catalogue equals a rebuild's. Over a
    /// collection of three items: an approval change
    /// (`search_is_collection_approved`), a creatorship transfer (`creator`),
    /// the store's global minter turned over and back
    /// (`search_is_store_minter`; turning it off moves no item date), and an
    /// editability change, which no item carries.
    #[tokio::test]
    async fn a_resume_rewrites_every_item_a_collection_event_changes() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        let add = logged()
            .into_iter()
            .rfind(|e| e.kind == KIND_ADD_ITEM && e.contract_address == CREATED)
            .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        collections_index::insert_events(&mut conn, NET, &[past_the_log(&add, 98_000_000, "2")])
            .await
            .unwrap();
        drop(conn);
        project(&pool, &owner, NET, NET.chain_id(), 98_000_000)
            .await
            .unwrap();
        let at = |block: i64, kind: &'static str| CollectionEvent {
            block_number: block,
            log_index: 0,
            block_time: 1_600_000_000 + block,
            kind,
            contract_address: CREATED.into(),
            ..Default::default()
        };
        let rewritten = |before: &Carried, after: &Carried| -> Vec<String> {
            assert_eq!(before.len(), 3);
            assert_eq!(
                before.iter().map(|i| &i.0).collect::<Vec<_>>(),
                after.iter().map(|i| &i.0).collect::<Vec<_>>()
            );
            before
                .iter()
                .zip(after)
                .filter(|(b, a)| b.1 != a.1)
                .map(|(_, a)| a.0.clone())
                .collect()
        };
        let all: Vec<String> = vec!["0".into(), "1".into(), "2".into()];

        // (1) The approval turned over: every item carries it, rewritten.
        let ((c0, i0), (c1, i1)) = {
            let was = held(&pool).await.0.2;
            resumed_over(
                &pool,
                &owner,
                CollectionEvent {
                    flag: Some(!was),
                    ..at(98_100_000, KIND_SET_APPROVED)
                },
            )
            .await
        };
        assert_eq!(c1.2, !c0.2);
        assert_ne!(c1.0, c0.0, "the collection row is rewritten");
        assert!(i1.iter().all(|i| i.3 == c1.2), "{i1:?}");
        assert_eq!(rewritten(&i0, &i1), all, "every item is rewritten");

        // (2) The creatorship transferred: every item carries the creator.
        let next = "0x00000000000000000000000000000000000c0ffe";
        let ((c0, i0), (c1, i1)) = {
            let was = held(&pool).await.0.1;
            resumed_over(
                &pool,
                &owner,
                CollectionEvent {
                    account: Some(next.into()),
                    previous_account: Some(was),
                    ..at(98_100_100, KIND_CREATORSHIP_TRANSFERRED)
                },
            )
            .await
        };
        assert_ne!(c0.1, next);
        assert_eq!(c1.1, next);
        assert!(i1.iter().all(|i| i.2 == next), "{i1:?}");
        assert_eq!(rewritten(&i0, &i1), all, "every item is rewritten");

        // (3) The store's global minter turned over, then back: each item
        // carries it unless the store is an item minter of its own.
        let store_global = held(&pool).await.0.3;
        for (block, on) in [(98_100_200, !store_global), (98_100_300, store_global)] {
            let ((c0, i0), (c1, i1)) = resumed_over(
                &pool,
                &owner,
                CollectionEvent {
                    account: Some(STORE_MATIC.into()),
                    flag: Some(on),
                    ..at(block, KIND_SET_GLOBAL_MINTER)
                },
            )
            .await;
            assert_eq!((c0.3, c1.3), (!on, on));
            assert_ne!(c1.0, c0.0, "the collection row is rewritten");
            let carry = |i: &(String, String, String, bool, bool, Vec<String>)| {
                on || i.5.iter().any(|m| m == STORE_MATIC)
            };
            assert!(i1.iter().all(|i| i.4 == carry(i)), "{i1:?}");
            let flipped: Vec<String> = i0
                .iter()
                .zip(&i1)
                .filter(|(b, a)| b.4 != a.4)
                .map(|(_, a)| a.0.clone())
                .collect();
            // Item 2, added past the log, has no item minter of its own.
            assert!(
                flipped.contains(&"2".to_string()),
                "the store minter changes item 2 ({on}): {flipped:?}"
            );
            let rewritten = rewritten(&i0, &i1);
            assert!(
                flipped.iter().all(|id| rewritten.contains(id)),
                "every item whose search_is_store_minter changed is rewritten ({on}): \
                 {flipped:?} not all in {rewritten:?}"
            );
        }

        // (4) The editability turned over: the collection row only.
        let ((c0, i0), (c1, i1)) = {
            let was = held(&pool).await.0.4;
            resumed_over(
                &pool,
                &owner,
                CollectionEvent {
                    flag: Some(!was),
                    ..at(98_100_400, KIND_SET_EDITABLE)
                },
            )
            .await
        };
        assert_eq!(c1.4, !c0.4);
        assert_ne!(c1.0, c0.0, "the collection row is rewritten");
        assert!(rewritten(&i0, &i1).is_empty(), "no item carries it");
    }

    #[tokio::test]
    async fn deferred_publication_rolls_back_the_catalogue_and_cursor_together() {
        let Some((pool, owner)) = setup(false).await else {
            return;
        };
        let ix = CollectionsIndex::on(collections_index::POLYGON, true);
        let block = 97_895_000_i64;
        sqlx::query(
            "UPDATE shop.chain_cursor SET last_block = $1, last_block_hash = $2,
             fold_through = $1, folded_block = $1::bigint - 1, folded_at = timezone('UTC', now())
             WHERE indexer = $3 AND network = 'matic'",
        )
        .bind(block)
        .bind(WALKED)
        .bind(owner.indexer)
        .execute(&pool)
        .await
        .unwrap();
        let cursor = || chain_walk::cursor(&pool, owner.indexer, NET);
        let standing = cursor().await.unwrap().unwrap();
        let mirrored = catalogue(&pool).await;
        assert_eq!(mirrored.0.len(), 1);
        // Publishing would replace the mirror, but one creation read is missing.
        assert!(
            !chain_walk::mark_folded(&pool, &ix, &owner, block)
                .await
                .unwrap()
        );
        assert_eq!(cursor().await.unwrap().unwrap(), standing);
        assert_eq!(catalogue(&pool).await, mirrored);

        proven(&pool, &[seed()]).await;
        assert!(
            chain_walk::mark_folded(&pool, &ix, &owner, block)
                .await
                .unwrap()
        );
        assert_eq!(cursor().await.unwrap().unwrap().folded_block, Some(block));
        assert_eq!(catalogue(&pool).await.1.len(), 2);
        assert_eq!(completeness(&pool).await, (0, 1));
    }

    /// A walked collection without its creation read waits, without
    /// holding the projection back; once read, the next projection writes it.
    #[tokio::test]
    async fn a_collection_waits_for_its_creation_read() {
        let Some((pool, owner)) = setup(false).await else {
            return;
        };
        let out = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!((out.collections, out.waiting), (0, 1));
        assert_eq!(catalogue(&pool).await, (vec![], vec![]));
        assert_eq!(
            completeness(&pool).await,
            (1, 1),
            "one collection pending: not complete"
        );
        // A row written before reads were proven (no hash): not taken.
        sqlx::query(
            "INSERT INTO shop.collection_seed (network, contract_address, name, symbol, creator, is_approved, is_editable, read_block) \
             VALUES ('matic', $1, 'Legacy', 'L', '0x23be90335e79d3245615985d91f69814f98a0fab', true, true, 97700000)",
        )
        .bind(CREATED)
        .execute(&pool)
        .await
        .unwrap();
        let out = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!(
            (out.collections, out.waiting),
            (0, 1),
            "a read not proven on the walked branch is not taken"
        );
        proven(&pool, &[seed()]).await;
        let out = project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert_eq!(
            (out.rebuilt, out.collections, out.replayed, out.waiting),
            (false, 1, 1, 0)
        );
        assert_eq!(catalogue(&pool).await.1.len(), 2);
        assert_eq!(
            completeness(&pool).await,
            (0, 3),
            "the late read, once proven, completes it at the same block"
        );
    }

    /// The marker's pending count and generation, for the next change's reads.
    async fn completeness(pool: &PgPool) -> (i32, i64) {
        sqlx::query_as(
            "SELECT pending, generation FROM shop.collection_projection WHERE network = 'matic'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn approved(pool: &PgPool) -> bool {
        sqlx::query_scalar("SELECT is_approved FROM shop.collections WHERE network = 'matic'")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn seeds(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM shop.collection_seed")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn rewind_to(pool: &PgPool, to: i64) {
        let ix = CollectionsIndex::on(collections_index::POLYGON, true);
        let mut tx = pool.begin().await.unwrap();
        crate::market::chain_walk::ChainIndex::rewind(&ix, &mut tx, to)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// A rewind drops the creation reads taken past it: a read of a branch
    /// the chain left (one that saw an approval the new branch lacks) is
    /// read again, and the fold takes the new one.
    #[tokio::test]
    async fn a_rewind_drops_the_creation_reads_past_it() {
        let Some((pool, owner)) = setup(false).await else {
            return;
        };
        let read_after_approval = Seed {
            read_block: 97_740_000,
            ..seed()
        };
        proven(&pool, &[read_after_approval]).await;
        project(&pool, &owner, NET, NET.chain_id(), 97_895_000)
            .await
            .unwrap();
        assert!(approved(&pool).await);
        // The branch past 97,720,000, the approval at 97,732,808 with it, is gone.
        rewind_to(&pool, 97_720_000).await;
        assert_eq!(seeds(&pool).await, 0);
        let new_branch = Seed {
            is_approved: false,
            read_block: 97_721_000,
            ..seed()
        };
        proven(&pool, &[new_branch]).await;
        let out = project(&pool, &owner, NET, NET.chain_id(), 97_721_000)
            .await
            .unwrap();
        assert!(out.rebuilt);
        assert!(
            !approved(&pool).await,
            "the new branch's read, not the old one's"
        );
    }

    /// Creation reads taken before a rewind (or a new owner) are not
    /// written after it; one written while it runs is deleted by it.
    #[tokio::test]
    async fn creation_reads_never_outlive_the_rewind_they_raced() {
        let Some((pool, _owner)) = setup(false).await else {
            return;
        };
        let before = seed_token(&pool).await;
        rewind_to(&pool, 97_800_000).await;
        assert_eq!(
            collections_index::write_seeds(&pool, NET, &[seed()], WALKED, before)
                .await
                .unwrap(),
            0,
            "taken before the rewind"
        );

        let mut writing = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock_shared($1, 137)")
            .bind(collections_index::READS_LOCK)
            .execute(&mut *writing)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO shop.collection_seed (network, contract_address, name, symbol, creator, is_approved, is_editable, read_block) \
             VALUES ('matic', $1, 'n', 's', '0x23be90335e79d3245615985d91f69814f98a0fab', true, true, 97800000)",
        )
        .bind(CREATED)
        .execute(&mut *writing)
        .await
        .unwrap();
        let rewinding = {
            let pool = pool.clone();
            tokio::spawn(async move { rewind_to(&pool, 97_720_000).await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !rewinding.is_finished(),
            "the rewind waits for the write in flight"
        );
        writing.commit().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), rewinding)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(seeds(&pool).await, 0, "deleted by the rewind it raced");
    }

    /// A mirror page that read the network as unowned holds the shared lock
    /// to its commit: the projection that takes the network waits for it,
    /// then replaces what it wrote.
    #[tokio::test]
    async fn the_projection_waits_for_a_mirror_page_in_flight() {
        let Some((pool, owner)) = setup(true).await else {
            return;
        };
        let mut page = pool.begin().await.unwrap();
        lock(&mut page, NET, false).await.unwrap();
        assert!(!owned(&mut page, NET).await.unwrap());
        sqlx::query("UPDATE shop.collections SET name = 'in flight' WHERE network = 'matic'")
            .execute(&mut *page)
            .await
            .unwrap();
        let projecting = {
            let (pool, owner) = (pool.clone(), owner.clone());
            tokio::spawn(
                async move { project(&pool, &owner, NET, NET.chain_id(), 97_895_000).await },
            )
        };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(
            !projecting.is_finished(),
            "the projection waits for the page"
        );
        page.commit().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), projecting)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let names: Vec<String> =
            sqlx::query_scalar("SELECT name FROM shop.collections WHERE network = 'matic'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(names, vec!["World Track Memorabilia".to_string()]);
    }
}
