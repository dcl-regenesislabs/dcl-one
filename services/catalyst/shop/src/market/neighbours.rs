//! Item co-ownership neighbours for `/v3/catalog/suggested`, derived from the
//! nft index: for every item held with others, its top [`NEIGHBORS_PER_ITEM`]
//! candidate items by a cosine over the wallets currently holding both,
//! shrunk by the co-owner count (`sim * co / (co + 10)`), with the hoarder
//! damping `|items(wallet)|^(-1/4)` and wallets outside [2, 500] distinct
//! items left out. Anchors are every item; neighbours only approved,
//! non-social ones.
//!
//! The source differs from the old job's: it read every *paid acquisition*
//! (squid `mint` with a primary sale price, and `sale`), which the transfer
//! log does not carry; this reads *current holdings* from `shop.nft`
//! (a v2 token by its item id, a v1 token by its collection URN and
//! wearable id). The band still drops the airdrop farms the paid filter was
//! for. The table is rebuilt whole, in one transaction, once the nft index is
//! published on a network ([`published_networks`]), and `item_neighbors_meta`
//! names the folds it was built from. A rebuild is due
//! `MARKETPLACE_NEIGHBOURS_INTERVAL_SECS` after the `built_at` of that row,
//! not after the process started: a restart leaves a fresh table alone
//! ([`rebuild_due_in`]). A build that left a network out is looked at again
//! within [`MIN_REBUILD_INTERVAL`], and rebuilt once that network publishes.
//! Until a build exists the rail answers the trending fallback
//! (`personalized: false`), as the old rail did for a wallet it knew nothing
//! about.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chrono::Utc;
use futures::TryStreamExt;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool, Row};

use super::MarketplaceState;
use super::casts::{self, OutOfRange};
use super::chain_walk::{self, ChainNet, INDEXER_NFT};
use super::nft_index::Catalogue;
use crate::jobs::{Jobs, PeriodicCfg};

pub const ALGORITHM: &str = "co-ownership-holdings-v1";
pub const NEIGHBORS_PER_ITEM: usize = 50;
pub const MIN_CO_OWNERS: u32 = 3;
pub const CO_OWNERSHIP_SHRINKAGE: f64 = 10.0;
pub const MIN_WALLET_ITEMS: usize = 2;
pub const MAX_WALLET_ITEMS: usize = 500;
/// Per-wallet scratch space in the accumulation loop, independent of the band.
const MAX_WALLET_ITEMS_BUFFER: usize = 512;
pub const DEFAULT_BLOCK_WIDTH: usize = 128;
/// Any constant; the same in every replica (the old job's key).
const REBUILD_SESSION_LOCK_KEY: i64 = 8_421_312;
/// Held by the swap's transaction. The session lock above is on another
/// connection: when that one drops mid-rebuild a second rebuild starts, and
/// only this lock keeps the two swaps apart.
const SWAP_LOCK_KEY: i64 = 8_421_313;

/// Acquisitions in compressed row form, one row per wallet: wallet `w` owns
/// `[offsets[w], offsets[w + 1])`; `weights` carries the hoarder damping.
#[derive(Debug, Default)]
pub struct AcquisitionMatrix {
    pub offsets: Vec<i32>,
    pub items: Vec<i32>,
    pub weights: Vec<f32>,
    pub wallet_count: usize,
    pub item_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NeighborRow {
    pub item: usize,
    pub neighbor: usize,
    pub sim: f64,
    pub support: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct CoOwnershipOptions {
    pub min_support: u32,
    pub neighbors_per_item: usize,
    pub shrinkage: f64,
    pub block_width: usize,
}

impl Default for CoOwnershipOptions {
    fn default() -> Self {
        Self {
            min_support: MIN_CO_OWNERS,
            neighbors_per_item: NEIGHBORS_PER_ITEM,
            shrinkage: CO_OWNERSHIP_SHRINKAGE,
            block_width: DEFAULT_BLOCK_WIDTH,
        }
    }
}

/// A matrix id or offset as an index; a negative one is out of bounds.
fn ix(v: i32) -> usize {
    usize::try_from(v).unwrap_or(usize::MAX)
}

/// The per-item weight vector's L2 norm over the damped weights.
pub fn compute_norms(matrix: &AcquisitionMatrix) -> Vec<f64> {
    let mut norms = vec![0.0f64; matrix.item_count];
    for (i, item) in matrix.items.iter().enumerate() {
        let weight = matrix.weights[i] as f64;
        norms[ix(*item)] += weight * weight;
    }
    for norm in norms.iter_mut() {
        *norm = norm.sqrt();
    }
    norms
}

/// The hoarder damping: a wallet's own dot product is `1 / sqrt(size)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the factor is in (0, 1], which f32 holds"
)]
pub fn damp(wallet_size: usize) -> f32 {
    let size = u32::try_from(wallet_size.max(1)).unwrap_or(u32::MAX);
    f64::from(size).powf(-0.25) as f32
}

/// For every anchor item, the top-K candidate items most often held by the
/// same wallets, blocked over neighbour columns so the accumulator stays
/// `item_count * block_width * 8` bytes whatever the catalogue size.
pub fn build_co_ownership_neighbors(
    matrix: &AcquisitionMatrix,
    is_candidate: &[bool],
    options: CoOwnershipOptions,
) -> Vec<NeighborRow> {
    let item_count = matrix.item_count;
    let norms = compute_norms(matrix);
    let mut columns: Vec<usize> = Vec::new();
    let mut column_of = vec![-1i32; item_count];
    for item in 0..item_count {
        if is_candidate.get(item).copied().unwrap_or(false) && norms[item] > 0.0 {
            let Ok(column) = i32::try_from(columns.len()) else {
                break;
            };
            column_of[item] = column;
            columns.push(item);
        }
    }
    if columns.is_empty() {
        return Vec::new();
    }
    let k = options.neighbors_per_item.clamp(1, columns.len());
    let mut heaps = TopKHeaps::new(item_count, k);
    let width = options.block_width.max(1).min(columns.len());
    let mut dot = vec![0.0f64; item_count * width];
    let mut support = vec![0u32; item_count * width];
    let mut in_block = [0usize; MAX_WALLET_ITEMS_BUFFER];
    let mut in_block_weight = [0.0f64; MAX_WALLET_ITEMS_BUFFER];
    let mut block_start = 0usize;
    while block_start < columns.len() {
        let block_end = (block_start + width).min(columns.len());
        let block_size = block_end - block_start;
        dot.fill(0.0);
        support.fill(0);
        for wallet in 0..matrix.wallet_count {
            let from = ix(matrix.offsets[wallet]);
            let to = ix(matrix.offsets[wallet + 1]);
            let mut hits = 0usize;
            for i in from..to {
                if hits >= in_block.len() {
                    break;
                }
                // Not a candidate (-1) or outside the block: skipped.
                if let Ok(column) = usize::try_from(column_of[ix(matrix.items[i])])
                    && column >= block_start
                    && column < block_end
                {
                    in_block[hits] = column - block_start;
                    in_block_weight[hits] = matrix.weights[i] as f64;
                    hits += 1;
                }
            }
            if hits == 0 {
                continue;
            }
            for i in from..to {
                let anchor = ix(matrix.items[i]);
                let anchor_weight = matrix.weights[i] as f64;
                let anchor_column = usize::try_from(column_of[anchor])
                    .ok()
                    .and_then(|c| c.checked_sub(block_start));
                let base = anchor * width;
                for j in 0..hits {
                    let column = in_block[j];
                    if Some(column) == anchor_column {
                        continue;
                    }
                    dot[base + column] += anchor_weight * in_block_weight[j];
                    support[base + column] += 1;
                }
            }
        }
        for anchor in 0..item_count {
            let anchor_norm = norms[anchor];
            if anchor_norm == 0.0 {
                continue;
            }
            let base = anchor * width;
            for column in 0..block_size {
                let co = support[base + column];
                if co < options.min_support {
                    continue;
                }
                let neighbor = columns[block_start + column];
                let denominator = anchor_norm * norms[neighbor];
                if denominator == 0.0 {
                    continue;
                }
                let co_f = co as f64;
                let sim = (dot[base + column] / denominator) * (co_f / (co_f + options.shrinkage));
                if sim > 0.0 {
                    heaps.offer(anchor, neighbor, sim, co);
                }
            }
        }
        block_start += width;
    }
    heaps.drain()
}

/// One bounded min-heap per anchor, flat so there is no per-item allocation.
struct TopKHeaps {
    sims: Vec<f64>,
    neighbors: Vec<usize>,
    supports: Vec<u32>,
    sizes: Vec<usize>,
    k: usize,
}

impl TopKHeaps {
    fn new(item_count: usize, k: usize) -> Self {
        Self {
            sims: vec![0.0; item_count * k],
            neighbors: vec![0; item_count * k],
            supports: vec![0; item_count * k],
            sizes: vec![0; item_count],
            k,
        }
    }

    fn offer(&mut self, anchor: usize, neighbor: usize, sim: f64, support: u32) {
        let base = anchor * self.k;
        let size = self.sizes[anchor];
        if size < self.k {
            self.sims[base + size] = sim;
            self.neighbors[base + size] = neighbor;
            self.supports[base + size] = support;
            self.sizes[anchor] = size + 1;
            if size + 1 == self.k {
                self.heapify(base);
            }
            return;
        }
        if sim <= self.sims[base] {
            return;
        }
        self.sims[base] = sim;
        self.neighbors[base] = neighbor;
        self.supports[base] = support;
        self.sift_down(base, 0, self.k);
    }

    fn drain(self) -> Vec<NeighborRow> {
        let mut rows = Vec::with_capacity(self.sizes.iter().sum());
        for (anchor, &size) in self.sizes.iter().enumerate() {
            if size == 0 {
                continue;
            }
            let base = anchor * self.k;
            let start = rows.len();
            rows.extend((0..size).map(|i| NeighborRow {
                item: anchor,
                neighbor: self.neighbors[base + i],
                sim: self.sims[base + i],
                support: self.supports[base + i],
            }));
            rows[start..].sort_unstable_by(|a, b| {
                b.sim
                    .partial_cmp(&a.sim)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.neighbor.cmp(&b.neighbor))
            });
        }
        rows
    }

    fn heapify(&mut self, base: usize) {
        for i in (0..self.k / 2).rev() {
            self.sift_down(base, i, self.k);
        }
    }

    fn sift_down(&mut self, base: usize, start: usize, size: usize) {
        let mut root = start;
        loop {
            let left = 2 * root + 1;
            if left >= size {
                break;
            }
            let mut smallest = left;
            let right = left + 1;
            if right < size && self.sims[base + right] < self.sims[base + left] {
                smallest = right;
            }
            if self.sims[base + smallest] >= self.sims[base + root] {
                break;
            }
            self.sims.swap(base + root, base + smallest);
            self.neighbors.swap(base + root, base + smallest);
            self.supports.swap(base + root, base + smallest);
            root = smallest;
        }
    }
}

/// An item's identity: `(network, contract, item_id)`, the items mirror's key.
pub type ItemKey = (String, String, String);

/// Every (wallet, item) currently held, one row each, for the networks
/// given, in wallet order, wallets outside the band dropped in SQL.
const HOLDINGS_SQL: &str = "
WITH held AS (
    SELECT n.owner AS wallet, n.network, n.contract_address, n.item_id
    FROM shop.nft n
    WHERE n.network = 'matic' AND 'matic' = ANY($1) AND n.owner IS NOT NULL AND n.item_id IS NOT NULL
  UNION
    SELECT n.owner, i.network, i.contract_address, i.item_id
    FROM shop.nft n
    JOIN shop.collections c ON c.network = n.network AND c.contract_address = n.contract_address
    JOIN shop.items i ON i.urn = c.urn || ':' || n.wearable_id
    WHERE n.network = 'ethereum' AND 'ethereum' = ANY($1) AND n.owner IS NOT NULL AND n.wearable_id IS NOT NULL
),
band AS (
    SELECT wallet FROM held GROUP BY wallet HAVING count(*) BETWEEN $2 AND $3
)
SELECT h.wallet, h.network, h.contract_address, h.item_id::text AS item_id
FROM held h JOIN band b ON b.wallet = h.wallet
ORDER BY h.wallet";

/// Folds wallet-ordered holdings into the compressed row matrix as they
/// arrive: one `i32` per (wallet, item), each item key interned once, the
/// wallet compared in place, so the (wallet, item) rows never exist as row
/// objects at the same time (the old loader's streaming contract; the
/// matrix is kept whole because the accumulator makes a pass per block).
#[derive(Debug, Default)]
pub struct MatrixBuilder {
    offsets: Vec<i32>,
    items: Vec<i32>,
    index: HashMap<String, i32>,
    keys: Vec<ItemKey>,
    wallet: Option<String>,
    scratch: String,
}

impl MatrixBuilder {
    pub fn new() -> Self {
        Self {
            offsets: vec![0],
            ..Default::default()
        }
    }

    /// Fails once the matrix outgrows its `i32` ids and offsets.
    pub fn push(
        &mut self,
        wallet: &str,
        network: &str,
        contract: &str,
        item: &str,
    ) -> Result<(), OutOfRange> {
        // Every offset, the final one included, fits.
        casts::len_i32(self.items.len() + 1)?;
        if self.wallet.as_deref() != Some(wallet) {
            if self.wallet.is_some() {
                self.offsets.push(casts::len_i32(self.items.len())?);
            }
            self.wallet = Some(wallet.to_string());
        }
        let id = match self.lookup_item(network, contract, item) {
            Some(id) => id,
            None => {
                let id = casts::len_i32(self.keys.len())?;
                self.index.insert(self.scratch.clone(), id);
                self.keys
                    .push((network.to_string(), contract.to_string(), item.to_string()));
                id
            }
        };
        self.items.push(id);
        Ok(())
    }

    /// Leave the encoded key in scratch so push can insert it on a miss.
    fn lookup_item(&mut self, network: &str, contract: &str, item: &str) -> Option<i32> {
        self.scratch.clear();
        for (i, part) in [network, contract, item].into_iter().enumerate() {
            if i > 0 {
                self.scratch.push('\0');
            }
            self.scratch.push_str(part);
        }
        self.index.get(self.scratch.as_str()).copied()
    }

    pub fn pairs(&self) -> usize {
        self.items.len()
    }

    /// The matrix (weights from each wallet's size) and the item keys by id.
    pub fn finish(mut self) -> (AcquisitionMatrix, Vec<ItemKey>) {
        if self.wallet.is_some() {
            // `push` keeps the length within `i32`.
            self.offsets
                .push(i32::try_from(self.items.len()).unwrap_or(i32::MAX));
        }
        let wallet_count = self.offsets.len() - 1;
        let mut weights = vec![0.0f32; self.items.len()];
        for wallet in 0..wallet_count {
            let (from, to) = (ix(self.offsets[wallet]), ix(self.offsets[wallet + 1]));
            weights[from..to].fill(damp(to - from));
        }
        let item_count = self.keys.len();
        (
            AcquisitionMatrix {
                offsets: self.offsets,
                items: self.items,
                weights,
                wallet_count,
                item_count,
            },
            self.keys,
        )
    }
}

/// The matrix of `rows` (wallet-ordered): [`MatrixBuilder`] over a slice.
pub fn build_matrix(
    rows: &[(String, ItemKey)],
) -> Result<(AcquisitionMatrix, Vec<ItemKey>), OutOfRange> {
    let mut builder = MatrixBuilder::new();
    for (wallet, (network, contract, item)) in rows {
        builder.push(wallet, network, contract, item)?;
    }
    Ok(builder.finish())
}

/// The longest the holdings scan may stream before the rebuild gives up (the
/// old loader's scan deadline; the statement's own timeout bounds the SQL).
pub const HOLDINGS_SCAN_DEADLINE: Duration = Duration::from_secs(900);
/// Wall-clock budget for reading and matching all candidate rows.
const CANDIDATE_SCAN_DEADLINE: Duration = Duration::from_secs(900);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RebuildOutcome {
    pub skipped: Option<String>,
    pub wallets: usize,
    pub items: usize,
    pub rows: usize,
}

/// One rebuild under the session advisory lock (replicas take turns): read
/// the holdings of the `published` networks, each with the block its nft
/// index published (as [`published_networks`] reads them), compute off the
/// runtime, swap the table whole in one transaction with its meta row. The
/// swap takes its own transaction lock, so two never interleave, and commits
/// only while `fence` is the job lease's latest claim, so a rebuild still
/// computing after another process took the lease cannot replace that
/// process's newer table with one built from older holdings.
pub async fn rebuild_fenced(
    pool: &PgPool,
    fence: Option<&crate::jobs::Fence>,
    published: &[(ChainNet, i64)],
) -> anyhow::Result<RebuildOutcome> {
    let networks: Vec<String> = published
        .iter()
        .map(|(net, _)| net.db_name().to_string())
        .collect();
    let block = |net: ChainNet| {
        published
            .iter()
            .find(|(n, _)| *n == net)
            .map(|(_, block)| *block)
    };
    rebuild_from_fenced(
        pool,
        fence,
        &networks,
        block(ChainNet::Matic),
        block(ChainNet::Ethereum),
    )
    .await
}

/// A rebuild over the given networks, unfenced (the tests and the bench pass
/// them directly).
pub async fn rebuild_from(
    pool: &PgPool,
    networks: &[String],
    matic_block: Option<i64>,
    ethereum_block: Option<i64>,
) -> anyhow::Result<RebuildOutcome> {
    rebuild_from_fenced(pool, None, networks, matic_block, ethereum_block).await
}

/// [`rebuild_from`] with the swap fenced as in [`rebuild_fenced`].
pub async fn rebuild_from_fenced(
    pool: &PgPool,
    fence: Option<&crate::jobs::Fence>,
    networks: &[String],
    matic_block: Option<i64>,
    ethereum_block: Option<i64>,
) -> anyhow::Result<RebuildOutcome> {
    if networks.is_empty() {
        return Ok(RebuildOutcome {
            skipped: Some("no network's nft index is published".into()),
            ..Default::default()
        });
    }
    let mut guard = pool.acquire().await?;
    // A cancelled lock acquisition can have reached PostgreSQL. Never return
    // this session to the pool while a rebuild lock could still be held.
    guard.close_on_drop();
    let held: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
        .bind(REBUILD_SESSION_LOCK_KEY)
        .fetch_one(&mut *guard)
        .await?;
    if !held {
        return Ok(RebuildOutcome {
            skipped: Some("another replica is rebuilding".into()),
            ..Default::default()
        });
    }
    rebuild_locked(&mut guard, fence, networks, matic_block, ethereum_block).await
}

async fn rebuild_locked(
    conn: &mut PgConnection,
    fence: Option<&crate::jobs::Fence>,
    networks: &[String],
    matic_block: Option<i64>,
    ethereum_block: Option<i64>,
) -> anyhow::Result<RebuildOutcome> {
    let mut builder = {
        let started = std::time::Instant::now();
        let mut builder = MatrixBuilder::new();
        let mut tx = conn.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '900s'")
            .execute(&mut *tx)
            .await?;
        {
            let mut stream = sqlx::query(HOLDINGS_SQL)
                .bind(networks)
                .bind(casts::len_i64(MIN_WALLET_ITEMS))
                .bind(casts::len_i64(MAX_WALLET_ITEMS))
                .fetch(&mut *tx);
            while let Some(r) = stream.try_next().await? {
                builder.push(
                    r.try_get::<&str, _>("wallet")?,
                    r.try_get::<&str, _>("network")?,
                    r.try_get::<&str, _>("contract_address")?,
                    r.try_get::<&str, _>("item_id")?,
                )?;
                if builder.pairs().is_multiple_of(65_536)
                    && started.elapsed() > HOLDINGS_SCAN_DEADLINE
                {
                    anyhow::bail!(
                        "the holdings scan passed {} s after {} rows",
                        HOLDINGS_SCAN_DEADLINE.as_secs(),
                        builder.pairs()
                    );
                }
            }
        }
        tx.commit().await?;
        builder
    };
    let mut is_candidate = vec![false; builder.keys.len()];
    tokio::time::timeout(CANDIDATE_SCAN_DEADLINE, async {
        let mut tx = conn.begin().await?;
        sqlx::raw_sql("SET TRANSACTION READ ONLY; SET LOCAL statement_timeout = '900s'")
            .execute(&mut *tx)
            .await?;
        let mut candidates = sqlx::query("SELECT network, contract_address, item_id::text AS item_id FROM shop.items WHERE search_is_collection_approved AND emote_outcome_type IS NULL")
            .fetch(&mut *tx);
        while let Some(row) = candidates.try_next().await? {
            if let Some(id) = builder.lookup_item(
                row.try_get("network")?,
                row.try_get("contract_address")?,
                row.try_get("item_id")?,
            ) {
                is_candidate[ix(id)] = true;
            }
        }
        drop(candidates);
        tx.commit().await
    })
    .await
    .map_err(|_| anyhow::anyhow!("the item-neighbours candidate scan timed out"))??;
    let (neighbours, keys, wallets) = tokio::task::spawn_blocking(move || {
        let (matrix, keys) = builder.finish();
        (
            build_co_ownership_neighbors(&matrix, &is_candidate, CoOwnershipOptions::default()),
            keys,
            matrix.wallet_count,
        )
    })
    .await?;
    let mut tx = conn.begin().await?;
    sqlx::query("SET LOCAL statement_timeout = '900s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SWAP_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.item_neighbors")
        .execute(&mut *tx)
        .await?;
    let mut rank: HashMap<usize, i16> = HashMap::new();
    for chunk in neighbours.chunks(5000) {
        let mut item_networks = Vec::with_capacity(chunk.len());
        let mut contracts = Vec::with_capacity(chunk.len());
        let mut items = Vec::with_capacity(chunk.len());
        let mut neighbour_networks = Vec::with_capacity(chunk.len());
        let mut neighbour_contracts = Vec::with_capacity(chunk.len());
        let mut neighbour_items = Vec::with_capacity(chunk.len());
        let mut similarities = Vec::with_capacity(chunk.len());
        let mut supports = Vec::with_capacity(chunk.len());
        let mut ranks = Vec::with_capacity(chunk.len());
        for row in chunk {
            let r = rank.entry(row.item).or_insert(0);
            *r += 1;
            let (a, b) = (&keys[row.item], &keys[row.neighbor]);
            item_networks.push(a.0.as_str());
            contracts.push(a.1.as_str());
            items.push(a.2.as_str());
            neighbour_networks.push(b.0.as_str());
            neighbour_contracts.push(b.1.as_str());
            neighbour_items.push(b.2.as_str());
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a similarity in (0, 1], stored as real"
            )]
            similarities.push((row.sim.min(1.0)) as f32);
            supports.push(casts::to_i32(row.support)?);
            ranks.push(*r);
        }
        sqlx::query(
            "INSERT INTO shop.item_neighbors (network, contract_address, item_id, neighbor_network, neighbor_contract_address, neighbor_item_id, sim, support, rank) \
             SELECT a, b, c::numeric, d, e, f::numeric, g, h, i FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::real[], $8::int[], $9::smallint[]) AS u(a, b, c, d, e, f, g, h, i)",
        )
        .bind(&item_networks[..])
        .bind(&contracts[..])
        .bind(&items[..])
        .bind(&neighbour_networks[..])
        .bind(&neighbour_contracts[..])
        .bind(&neighbour_items[..])
        .bind(&similarities[..])
        .bind(&supports[..])
        .bind(&ranks[..])
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        "INSERT INTO shop.item_neighbors_meta (id, built_at, algorithm, wallets, items, rows_written, source_folded_block_matic, source_folded_block_ethereum) \
         VALUES (1, timezone('UTC', now()), $1, $2, $3, $4, $5, $6) \
         ON CONFLICT (id) DO UPDATE SET built_at = EXCLUDED.built_at, algorithm = EXCLUDED.algorithm, wallets = EXCLUDED.wallets, items = EXCLUDED.items, \
             rows_written = EXCLUDED.rows_written, source_folded_block_matic = EXCLUDED.source_folded_block_matic, source_folded_block_ethereum = EXCLUDED.source_folded_block_ethereum",
    )
    .bind(ALGORITHM)
    .bind(casts::len_i32(wallets)?)
    .bind(casts::len_i32(keys.len())?)
    .bind(casts::len_i32(neighbours.len())?)
    .bind(matic_block)
    .bind(ethereum_block)
    .execute(&mut *tx)
    .await?;
    super::mirrors::check_fence(fence, &mut tx).await?;
    tx.commit().await?;
    Ok(RebuildOutcome {
        skipped: None,
        wallets,
        items: keys.len(),
        rows: neighbours.len(),
    })
}

/// The floor of `MARKETPLACE_NEIGHBOURS_INTERVAL_SECS`; the wait after a
/// pass that was due but could not rebuild (no network's nft index is
/// published yet, or another replica holds the rebuild lock); and the longest
/// a build that left a network out waits before it is looked at again.
const MIN_REBUILD_INTERVAL: Duration = Duration::from_secs(600);
/// Upper bound of the random delay added to the wait for a build of every
/// network that is not due yet, and of the first pass's delay after start or
/// a lease handoff.
const REBUILD_JITTER: Duration = Duration::from_secs(300);

/// The last build as the schedule reads it from `shop.item_neighbors_meta`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LastBuild {
    /// Made by this [`ALGORITHM`].
    current: bool,
    /// Seconds since its `built_at`, on the database's clock.
    age_secs: f64,
    /// It folded Polygon's nft index (`source_folded_block_matic`).
    matic: bool,
    /// It folded Ethereum's (`source_folded_block_ethereum`).
    ethereum: bool,
}

impl LastBuild {
    fn folded(&self, net: ChainNet) -> bool {
        match net {
            ChainNet::Matic => self.matic,
            ChainNet::Ethereum => self.ethereum,
        }
    }
}

/// When the schedule looks at a build again that is not due yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotDue {
    /// A build of every network: due this long from now, once `interval` has
    /// passed since its `built_at`. The pass adds up to [`REBUILD_JITTER`].
    Until(Duration),
    /// A build that left out the networks named: looked at again after this
    /// long, at most [`MIN_REBUILD_INTERVAL`] and without jitter, so their
    /// items join soon after their index publishes.
    Recheck(Duration, Vec<ChainNet>),
}

/// When a rebuild is due: `None` when one is due now. That is when no build
/// exists, the last one was made by another [`ALGORITHM`], it left out a
/// network in `published`, or `interval` has passed since its `built_at`.
/// The age is taken on the database's clock, the one `built_at` was written
/// with. One keyed read of the meta row.
pub async fn rebuild_due_in(
    pool: &PgPool,
    interval: Duration,
    published: &[ChainNet],
) -> Result<Option<NotDue>, sqlx::Error> {
    let meta: Option<(bool, f64, bool, bool)> = sqlx::query_as(
        "SELECT algorithm = $1, EXTRACT(EPOCH FROM timezone('UTC', now()) - built_at)::float8, \
                source_folded_block_matic IS NOT NULL, source_folded_block_ethereum IS NOT NULL \
         FROM shop.item_neighbors_meta WHERE id = 1",
    )
    .bind(ALGORITHM)
    .fetch_optional(pool)
    .await?;
    let last = meta.map(|(current, age_secs, matic, ethereum)| LastBuild {
        current,
        age_secs,
        matic,
        ethereum,
    });
    Ok(due_in(last, interval, published))
}

/// [`rebuild_due_in`]'s rule. A `built_at` ahead of the clock counts as built
/// now. A build that left out a network not published yet is looked at again
/// within [`MIN_REBUILD_INTERVAL`], so that network's items join soon after
/// its index publishes rather than a whole interval later.
fn due_in(last: Option<LastBuild>, interval: Duration, published: &[ChainNet]) -> Option<NotDue> {
    let last = last?;
    if !last.current || published.iter().any(|net| !last.folded(*net)) {
        return None;
    }
    let age = Duration::try_from_secs_f64(last.age_secs.max(0.0)).unwrap_or(Duration::MAX);
    let left = interval.checked_sub(age).filter(|left| !left.is_zero())?;
    let left_out: Vec<ChainNet> = ChainNet::ALL
        .into_iter()
        .filter(|net| !last.folded(*net))
        .collect();
    if left_out.is_empty() {
        Some(NotDue::Until(left))
    } else {
        Some(NotDue::Recheck(left.min(MIN_REBUILD_INTERVAL), left_out))
    }
}

/// The networks whose nft index is published now, each with the block it
/// published: the publish marker alone (`chain_walk::published_block`),
/// checked against the chain the `catalogue` serves on that network, as
/// `owned_items::Rule::Fresh` checks it. The walk advances `last_block`
/// before it folds and publishes, so the stricter `chain_walk::ready_cursor`
/// misses a network that is serving for part of every pass. A pass reads
/// this once, and the schedule and the rebuild go by the same answer. A
/// database error fails the pass (the job's error backoff) rather than
/// building without that network.
///
/// The owned-items reads take the cursor and the rows on one snapshot; the
/// rebuild reads the holdings in a later transaction. While a walk is ahead
/// of its fold, `shop.nft` can already hold the rows of the next fold,
/// committed but not yet published, and a build takes them while its meta
/// row's `source_folded_block_*` names the published block. The neighbours
/// are statistical and those blocks are only checked for NULL, so a build
/// that runs one fold ahead is harmless.
pub async fn published_networks(
    pool: &PgPool,
    catalogue: Catalogue,
) -> Result<Vec<(ChainNet, i64)>, sqlx::Error> {
    let now = Utc::now();
    let mut published = Vec::new();
    for net in ChainNet::ALL {
        let chain_id = catalogue.chain_id(net);
        if let Some(block) =
            chain_walk::published_block(pool, INDEXER_NFT, net, chain_id, now).await?
        {
            published.push((net, block));
        }
    }
    Ok(published)
}

/// What one pass did.
#[derive(Debug)]
enum Pass {
    /// No rebuild was due.
    NotDue(NotDue),
    /// A rebuild ran, or was skipped.
    Rebuilt(RebuildOutcome),
}

/// One pass of `item-neighbours`: calls `rebuild` (over the `published`
/// networks) only when [`rebuild_due_in`] finds a rebuild due for them.
/// Returns the wait before the next pass and what the pass did. A build of
/// every network is looked at again when it falls due, plus up to `jitter`;
/// one that left a network out, within [`MIN_REBUILD_INTERVAL`]. A rebuild
/// that was skipped is retried after [`MIN_REBUILD_INTERVAL`]. After a
/// completed one the wait comes from the meta row it wrote, read as the next
/// pass will read it: `interval` for a build of every network, the recheck
/// for one that left a network out, and [`MIN_REBUILD_INTERVAL`] when the row
/// cannot be read or says a rebuild is due.
async fn scheduled_pass<F, Fut>(
    pool: &PgPool,
    interval: Duration,
    jitter: Duration,
    published: &[(ChainNet, i64)],
    rebuild: F,
) -> anyhow::Result<(Duration, Pass)>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = anyhow::Result<RebuildOutcome>>,
{
    let networks: Vec<ChainNet> = published.iter().map(|(net, _)| *net).collect();
    match rebuild_due_in(pool, interval, &networks).await? {
        Some(NotDue::Until(left)) => {
            let jittered = left.saturating_add(jitter.mul_f64(rand::random_range(0.0..1.0)));
            return Ok((jittered, Pass::NotDue(NotDue::Until(left))));
        }
        Some(NotDue::Recheck(left, left_out)) => {
            return Ok((left, Pass::NotDue(NotDue::Recheck(left, left_out))));
        }
        None => {}
    }
    let outcome = rebuild().await?;
    let floor = MIN_REBUILD_INTERVAL.min(interval);
    let wait = if outcome.skipped.is_some() {
        floor
    } else {
        match rebuild_due_in(pool, interval, &[]).await {
            Ok(Some(NotDue::Until(_))) => interval,
            Ok(Some(NotDue::Recheck(left, _))) => left,
            Ok(None) => floor,
            Err(e) => {
                tracing::warn!(error = %e, "item-neighbours: cannot read the build just made; looking again after the floor");
                floor
            }
        }
    };
    Ok((wait, Pass::Rebuilt(outcome)))
}

/// The job's progress line for a pass that did `pass` and waits `wait`.
fn progress(wait: Duration, pass: &Pass) -> String {
    match pass {
        Pass::NotDue(NotDue::Until(_)) => format!(
            "the last build is fresh; next check in {} s",
            wait.as_secs()
        ),
        Pass::NotDue(NotDue::Recheck(_, left_out)) => format!(
            "the last build left out {}; next check in {} s",
            left_out
                .iter()
                .map(|net| net.db_name())
                .collect::<Vec<_>>()
                .join(" and "),
            wait.as_secs()
        ),
        Pass::Rebuilt(RebuildOutcome {
            skipped: Some(why), ..
        }) => format!("skipped: {why}"),
        Pass::Rebuilt(outcome) => format!(
            "{} neighbour rows over {} items from {} wallets",
            outcome.rows, outcome.items, outcome.wallets
        ),
    }
}

/// Attaches `item-neighbours` with the nft index. Its first pass runs within
/// [`REBUILD_JITTER`] of start (or of taking the lease) and rebuilds only when
/// [`rebuild_due_in`] says so; each pass names the wait before the next
/// ([`scheduled_pass`]). The interval is `MARKETPLACE_NEIGHBOURS_INTERVAL_SECS`,
/// at least [`MIN_REBUILD_INTERVAL`].
pub fn spawn_job(state: &Arc<MarketplaceState>, jobs: &Jobs) {
    if !state.settings.market.indexes.nft_enabled {
        return;
    }
    let pool = state.pool.clone();
    let interval = state
        .settings
        .market
        .indexes
        .neighbours_interval
        .max(MIN_REBUILD_INTERVAL);
    let catalogue = state.settings.catalogue();
    let cfg = PeriodicCfg::every(interval)
        .with_jitter(REBUILD_JITTER)
        .with_error_backoff(Duration::from_secs(6 * 3600));
    jobs.spawn_periodic_leased_with_delay("item-neighbours", cfg, move |ctx| {
        let pool = pool.clone();
        async move {
            let published = published_networks(&pool, catalogue)
                .await
                .context("reading the nft index cursors")?;
            let (wait, pass) = scheduled_pass(&pool, interval, REBUILD_JITTER, &published, || {
                rebuild_fenced(&pool, ctx.fence(), &published)
            })
            .await?;
            ctx.progress(progress(wait, &pass));
            Ok(wait)
        }
    });
}

/// The meta row, for `/v1/indexes`.
pub async fn status(pool: &PgPool) -> Value {
    match crate::db::read_scope::named("indexes.status", sqlx::query("SELECT built_at, algorithm, wallets, items, rows_written FROM shop.item_neighbors_meta WHERE id = 1").fetch_optional(pool)).await {
        Ok(Some(r)) => json!({
            "builtAt": r.get::<chrono::NaiveDateTime, _>("built_at").and_utc().timestamp_millis(),
            "algorithm": r.get::<String, _>("algorithm"),
            "wallets": r.get::<i32, _>("wallets"), "items": r.get::<i32, _>("items"), "rows": r.get::<i32, _>("rows_written"),
        }),
        _ => Value::Null,
    }
}

/// A scored neighbour of the request's seeds: its network and wire id, the
/// summed similarity and the seed that contributed most (its network and
/// wire id). The two networks' contracts can share an address, so a
/// neighbour is its network and wire id.
#[derive(Clone, Debug, PartialEq)]
pub struct Scored {
    pub network: String,
    pub id: String,
    pub score: f64,
    pub seed_network: String,
    pub seed: String,
}

/// The neighbours of `seeds` (wire `contract-itemId` ids on their network),
/// minus `exclude`, strongest first, at most `limit`. An `exclude` entry is
/// a `network:contract-itemId` key, leaving out that network's item, or a
/// bare `contract-itemId`, leaving out both networks'. Empty when no build
/// exists.
pub async fn neighbours_of(
    pool: &PgPool,
    seeds: &[(String, String, String)],
    exclude: &[String],
    limit: i64,
) -> Result<Vec<Scored>, sqlx::Error> {
    let weighted: Vec<(String, String, String, f64)> = seeds
        .iter()
        .cloned()
        .map(|(n, c, i)| (n, c, i, 1.0))
        .collect();
    weighted_neighbours_of(pool, &weighted, exclude, None, limit).await
}

/// [`neighbours_of`] with a weight per seed (how much that signal is worth:
/// what the avatar wears outranks a holding): a neighbour scores the sum of
/// its similarities times its seeds' weights, and its seed is the one that
/// contributed most.
///
/// With an `owner`, every item that wallet holds is left out too, read in
/// the same statement (so on the caller's snapshot) before the limit: all
/// its holdings, not only those its seeds were drawn from. The held items
/// are distinct catalogue keys, at most the catalogue's size, and the test
/// is a `NOT IN` the planner hashes once. It runs on the scored candidates
/// (each neighbour once, after grouping, which a `MATERIALIZED` CTE keeps
/// from being pushed down to every edge), so a wallet of thousands costs a
/// hash probe per candidate, not a scan of its holdings. Every key column
/// is non-null (a Polygon token's `item_id IS NOT NULL`, an Ethereum
/// token's catalogue item), as `NOT IN` needs.
pub async fn weighted_neighbours_of<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    seeds: &[(String, String, String, f64)],
    exclude: &[String],
    owner: Option<&str>,
    limit: i64,
) -> Result<Vec<Scored>, sqlx::Error> {
    if seeds.is_empty() {
        return Ok(Vec::new());
    }
    let mut nets = Vec::with_capacity(seeds.len());
    let mut contracts = Vec::with_capacity(seeds.len());
    let mut items = Vec::with_capacity(seeds.len());
    let mut weights = Vec::with_capacity(seeds.len());
    for (n, c, i, w) in seeds {
        nets.push(n.clone());
        contracts.push(c.clone());
        items.push(i.clone());
        weights.push(*w);
    }
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH seed AS (SELECT * FROM UNNEST($1::text[], $2::text[], $3::text[], $6::float8[]) AS s(network, contract_address, item_id, weight)), \
              held AS (SELECT DISTINCT network, contract_address, item_id FROM ({held}) h), \
              scored AS MATERIALIZED ( \
                SELECT nb.neighbor_network AS network, nb.neighbor_contract_address AS contract_address, nb.neighbor_item_id AS item_id, \
                       sum(nb.sim * s.weight)::float8 AS score, \
                       (array_agg(nb.network ORDER BY nb.sim * s.weight DESC, nb.network, nb.contract_address, nb.item_id))[1] AS seed_network, \
                       (array_agg(nb.contract_address || '-' || nb.item_id::text ORDER BY nb.sim * s.weight DESC, nb.network, nb.contract_address, nb.item_id))[1] AS seed \
                FROM seed s JOIN shop.item_neighbors nb \
                  ON nb.network = s.network AND nb.contract_address = s.contract_address AND nb.item_id = s.item_id::numeric \
                WHERE NOT (nb.neighbor_contract_address || '-' || nb.neighbor_item_id::text) = ANY($4) \
                  AND NOT (nb.neighbor_network || ':' || nb.neighbor_contract_address || '-' || nb.neighbor_item_id::text) = ANY($4) \
                GROUP BY 1, 2, 3) \
         SELECT network, contract_address || '-' || item_id::text AS id, score, seed_network, seed FROM scored \
         WHERE (network, contract_address, item_id) NOT IN (SELECT network, contract_address, item_id FROM held) \
         ORDER BY score DESC, id, network LIMIT $5",
        held = held_rows("$7"),
    )))
    .bind(&nets)
    .bind(&contracts)
    .bind(&items)
    .bind(exclude)
    .bind(limit)
    .bind(&weights)
    .bind(owner.map(str::to_ascii_lowercase))
    .fetch_all(executor)
    .await?;
    Ok(rows
        .iter()
        .map(|r| Scored {
            network: r.get("network"),
            id: r.get("id"),
            score: r.get("score"),
            seed_network: r.get("seed_network"),
            seed: r.get("seed"),
        })
        .collect())
}

/// The items the wallet in parameter `owner` (a bind like `$1`) holds, one
/// row per held token: a Polygon v2 token names its item ID, and an Ethereum
/// v1 token names its item through its collection's URN and wearable ID.
/// Columns: `network`, `contract_address`, `item_id`, `transferred_at`.
fn held_rows(owner: &str) -> String {
    format!(
        "SELECT n.network, n.contract_address, n.item_id, n.transferred_at FROM shop.nft n \
         WHERE n.owner = {owner} AND n.network = 'matic' AND n.item_id IS NOT NULL \
         UNION ALL \
         SELECT i.network, i.contract_address, i.item_id, n.transferred_at FROM shop.nft n \
         JOIN shop.collections c ON c.network = n.network AND c.contract_address = n.contract_address \
         JOIN shop.items i ON i.urn = c.urn || ':' || n.wearable_id \
         WHERE n.owner = {owner} AND n.network = 'ethereum' AND n.wearable_id IS NOT NULL"
    )
}

/// A wallet's held items (the seeds its holdings give), most recently
/// received first, at most `limit`.
pub async fn held_items<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    wallet: &str,
    limit: i64,
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT network, contract_address, item_id FROM ( \
             SELECT DISTINCT ON (network, contract_address, item_id) network, contract_address, item_id::text AS item_id, transferred_at FROM ( \
                 {held} \
             ) h ORDER BY network, contract_address, item_id, transferred_at DESC \
         ) d ORDER BY transferred_at DESC LIMIT $2",
        held = held_rows("$1"),
    )))
    .bind(wallet.to_ascii_lowercase())
    .bind(limit)
    .fetch_all(executor)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                r.get("network"),
                r.get("contract_address"),
                r.get("item_id"),
            )
        })
        .collect())
}

/// Whether a neighbours build exists (the personalised rail's source).
pub async fn built<'e>(executor: impl sqlx::PgExecutor<'e>) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM shop.item_neighbors_meta WHERE id = 1)",
    )
    .fetch_one(executor)
    .await
    .unwrap_or(false)
}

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

    /// Wallets as item-index lists, folded with the hoarder damping.
    fn matrix(wallets: &[&[usize]], item_count: usize) -> AcquisitionMatrix {
        let mut offsets = vec![0i32];
        let mut items: Vec<i32> = Vec::new();
        let mut weights: Vec<f32> = Vec::new();
        for wallet in wallets {
            let damping = damp(wallet.len());
            for item in *wallet {
                items.push(*item as i32);
                weights.push(damping);
            }
            offsets.push(items.len() as i32);
        }
        AcquisitionMatrix {
            offsets,
            items,
            weights,
            wallet_count: wallets.len(),
            item_count,
        }
    }

    fn options(min_support: u32) -> CoOwnershipOptions {
        CoOwnershipOptions {
            min_support,
            ..Default::default()
        }
    }

    #[test]
    fn wallets_holding_both_items_push_each_towards_the_other() {
        let m = matrix(&[&[0, 1], &[0, 1], &[0, 1]], 3);
        let rows = build_co_ownership_neighbors(&m, &[true, true, true], options(3));
        assert!(rows.iter().any(|r| r.item == 0 && r.neighbor == 1));
        assert!(rows.iter().any(|r| r.item == 1 && r.neighbor == 0));
        assert!(rows.iter().all(|r| r.item != 2 && r.neighbor != 2));
        for row in &rows {
            assert_eq!(row.support, 3);
            assert!(row.sim > 0.0 && row.sim <= 1.0, "{row:?}");
        }
    }

    #[test]
    fn a_thin_pair_is_dropped_rather_than_ranked() {
        let m = matrix(&[&[0, 1], &[0, 1]], 2);
        assert!(build_co_ownership_neighbors(&m, &[true, true], options(3)).is_empty());
        assert!(!build_co_ownership_neighbors(&m, &[true, true], options(2)).is_empty());
    }

    #[test]
    fn support_shrinks_the_cosine_towards_zero() {
        let thin = matrix(&[&[0, 1], &[0, 1], &[0, 1]], 2);
        let thick = matrix(&vec![&[0usize, 1usize][..]; 60], 2);
        let thin_sim = build_co_ownership_neighbors(&thin, &[true, true], options(3))[0].sim;
        let thick_sim = build_co_ownership_neighbors(&thick, &[true, true], options(3))[0].sim;
        assert!(thick_sim > thin_sim, "{thick_sim} vs {thin_sim}");
    }

    #[test]
    fn a_non_candidate_can_anchor_but_never_be_a_neighbour() {
        let m = matrix(&[&[0, 1], &[0, 1], &[0, 1]], 2);
        let rows = build_co_ownership_neighbors(&m, &[false, true], options(3));
        assert!(rows.iter().any(|r| r.item == 0 && r.neighbor == 1));
        assert!(rows.iter().all(|r| r.neighbor != 0));
    }

    #[test]
    fn a_limit_above_the_candidate_count_keeps_every_eligible_neighbour() {
        let m = matrix(&[&[0, 1, 2], &[0, 1, 2], &[0, 1, 2], &[0, 1]], 3);
        let candidates = [false, true, true];
        let rows = build_co_ownership_neighbors(
            &m,
            &candidates,
            CoOwnershipOptions {
                neighbors_per_item: usize::MAX,
                ..options(3)
            },
        );
        let default_rows = build_co_ownership_neighbors(&m, &candidates, options(3));
        assert_eq!(rows, default_rows);
        let pairs: Vec<_> = rows.iter().map(|row| (row.item, row.neighbor)).collect();
        assert_eq!(pairs, [(0, 1), (0, 2), (1, 2), (2, 1)]);
    }

    #[test]
    fn blocking_over_columns_does_not_change_the_result() {
        let wallets: Vec<Vec<usize>> = (0..12)
            .map(|w| vec![w % 5, (w + 1) % 5, (w + 2) % 5])
            .collect();
        let borrowed: Vec<&[usize]> = wallets.iter().map(|w| w.as_slice()).collect();
        let m = matrix(&borrowed, 5);
        let candidates = [true; 5];
        let whole = build_co_ownership_neighbors(
            &m,
            &candidates,
            CoOwnershipOptions {
                block_width: 64,
                ..options(2)
            },
        );
        let blocked = build_co_ownership_neighbors(
            &m,
            &candidates,
            CoOwnershipOptions {
                block_width: 1,
                ..options(2)
            },
        );
        assert_eq!(whole.len(), blocked.len());
        for (a, b) in whole.iter().zip(blocked.iter()) {
            assert_eq!((a.item, a.neighbor), (b.item, b.neighbor));
            assert!((a.sim - b.sim).abs() < 1e-12, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn drain_orders_retained_neighbours_by_anchor_score_and_neighbour_id() {
        let mut heaps = TopKHeaps::new(6, 3);
        heaps.offer(4, 2, 0.25, 3);
        heaps.offer(0, 5, 0.75, 4);
        heaps.offer(0, 4, 0.25, 3);
        heaps.offer(0, 3, 0.75, 5);
        heaps.offer(0, 1, 1.0, 6);
        let actual: Vec<_> = heaps
            .drain()
            .into_iter()
            .map(|r| (r.item, r.neighbor, r.sim, r.support))
            .collect();
        assert_eq!(
            actual,
            [
                (0, 1, 1.0, 6),
                (0, 3, 0.75, 5),
                (0, 5, 0.75, 4),
                (4, 2, 0.25, 3)
            ]
        );
    }

    #[test]
    fn each_anchor_keeps_at_most_k_neighbours_strongest_first() {
        let wallets: Vec<Vec<usize>> = (1..6).map(|item| vec![0, item, item + 5]).collect();
        let borrowed: Vec<&[usize]> = wallets.iter().map(|w| w.as_slice()).collect();
        let m = matrix(&borrowed, 11);
        let rows = build_co_ownership_neighbors(
            &m,
            &[true; 11],
            CoOwnershipOptions {
                neighbors_per_item: 2,
                ..options(1)
            },
        );
        let anchor_rows: Vec<&NeighborRow> = rows.iter().filter(|r| r.item == 0).collect();
        assert_eq!(anchor_rows.len(), 2);
        assert!(anchor_rows[0].sim >= anchor_rows[1].sim);
    }

    #[test]
    fn the_hoarder_damping_makes_a_wallets_own_dot_product_one_over_sqrt_of_its_size() {
        for size in [1usize, 4, 16, 100] {
            let w = damp(size) as f64;
            assert!(
                (w * w * size as f64 - (size as f64).sqrt()).abs() < 1e-3,
                "{size}"
            );
        }
    }

    #[test]
    fn candidate_lookup_matches_the_full_held_item_key_without_adding_items() {
        let mut builder = MatrixBuilder::new();
        builder.push("a", "matic", "0xc", "12").unwrap();
        builder.push("a", "matic", "0xc1", "2").unwrap();
        assert_eq!(builder.lookup_item("matic", "0xc", "12"), Some(0));
        assert_eq!(builder.lookup_item("matic", "0xc1", "2"), Some(1));
        assert_eq!(builder.lookup_item("ethereum", "0xc", "12"), None);
        assert_eq!(builder.lookup_item("matic", "0xc", "3"), None);
        assert_eq!(builder.keys.len(), 2);
    }

    #[test]
    fn the_matrix_groups_consecutive_wallet_rows() {
        let k = |i: &str| ("matic".to_string(), "0xc".to_string(), i.to_string());
        let rows = vec![
            ("a".to_string(), k("1")),
            ("a".to_string(), k("2")),
            ("b".to_string(), k("2")),
        ];
        let (m, keys) = build_matrix(&rows).expect("a small matrix");
        assert_eq!(keys, vec![k("1"), k("2")]);
        assert_eq!(
            (m.wallet_count, m.item_count, m.offsets.clone()),
            (2, 2, vec![0, 2, 3])
        );
        assert_eq!(m.items, vec![0, 1, 1]);
        assert!((m.weights[0] - damp(2)).abs() < 1e-6 && (m.weights[2] - 1.0).abs() < 1e-6);
    }

    #[tokio::test]
    async fn a_single_connection_can_rebuild_and_cancellation_releases_its_lock() {
        let Some(db) = crate::test_db::OwnDatabase::create("neighbor_guard").await else {
            return;
        };
        let worker = db.another_pool(1).await;
        let run = || {
            let pool = worker.clone();
            tokio::spawn(async move { rebuild_from(&pool, &["matic".into()], Some(1), None).await })
        };
        let wait = Duration::from_secs(10);
        assert!(
            tokio::time::timeout(wait, run())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .skipped
                .is_none()
        );
        let mut blocker = db.pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SWAP_LOCK_KEY)
            .execute(&mut *blocker)
            .await
            .unwrap();
        let task = run();
        tokio::time::timeout(wait, async {
            loop {
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND database =
                     (SELECT oid FROM pg_database WHERE datname = current_database()) AND objid::bigint = $1 AND NOT granted)"
                ).bind(SWAP_LOCK_KEY).fetch_one(&db.pool).await.unwrap();
                if waiting { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        blocker.rollback().await.unwrap();
        tokio::time::timeout(wait, async {
            let mut fresh = db.pool.begin().await.unwrap();
            sqlx::query("SELECT pg_advisory_xact_lock($1)")
                .bind(REBUILD_SESSION_LOCK_KEY)
                .execute(&mut *fresh)
                .await
                .unwrap();
            fresh.commit().await.unwrap();
        })
        .await
        .expect("aborting a rebuild must release its session lock");
        worker.close().await;
        db.drop().await;
    }

    /// A rebuild still computing after another process took the lease read
    /// older holdings than the table that process swapped in.
    #[tokio::test]
    async fn a_rebuild_that_lost_its_lease_swaps_nothing() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        sqlx::query(
            "INSERT INTO shop.item_neighbors_meta (id, built_at, algorithm, wallets, items, rows_written, source_folded_block_matic) \
             VALUES (1, timezone('UTC', now()), 'newer', 9, 9, 1, 500)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.item_neighbors (network, contract_address, item_id, neighbor_network, neighbor_contract_address, neighbor_item_id, sim, support, rank) \
             VALUES ('matic', '0xaa', 1, 'matic', '0xbb', 2, 0.5, 3, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let kept = async || -> (String, Option<i64>, i64) {
            let (algorithm, block): (String, Option<i64>) = sqlx::query_as(
                "SELECT algorithm, source_folded_block_matic FROM shop.item_neighbors_meta WHERE id = 1",
            )
            .fetch_one(&pool)
            .await
            .unwrap();
            let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.item_neighbors")
                .fetch_one(&pool)
                .await
                .unwrap();
            (algorithm, block, rows)
        };

        let fence = crate::market::mirrors::tests::superseded_fence(&pool, "item-neighbours").await;
        let refused = super::rebuild_from_fenced(
            &pool,
            Some(&fence),
            &["matic".to_string()],
            Some(100),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{refused:#}").contains("was taken again"),
            "{refused:#}"
        );
        assert_eq!(kept().await, ("newer".to_string(), Some(500), 1));

        // The holder's rebuild swaps: no holdings here, so an empty table.
        let out = super::rebuild_from(&pool, &["matic".to_string()], Some(600), None)
            .await
            .unwrap();
        assert_eq!(out.skipped, None);
        assert_eq!(kept().await, (ALGORITHM.to_string(), Some(600), 0));
        pool.close().await;
    }

    /// Leaves the meta row a build of `algorithm` over both networks wrote
    /// `age` ago.
    async fn built(pool: &PgPool, algorithm: &str, age: Duration) {
        built_over(pool, algorithm, age, &ChainNet::ALL).await;
    }

    /// [`built`] over the `folded` networks only.
    async fn built_over(pool: &PgPool, algorithm: &str, age: Duration, folded: &[ChainNet]) {
        sqlx::query(
            "INSERT INTO shop.item_neighbors_meta (id, built_at, algorithm, wallets, items, rows_written, \
                 source_folded_block_matic, source_folded_block_ethereum) \
             VALUES (1, timezone('UTC', now()) - make_interval(secs => $2), $1, 1, 1, 1, $3, $4) \
             ON CONFLICT (id) DO UPDATE SET built_at = EXCLUDED.built_at, algorithm = EXCLUDED.algorithm, \
                 source_folded_block_matic = EXCLUDED.source_folded_block_matic, \
                 source_folded_block_ethereum = EXCLUDED.source_folded_block_ethereum",
        )
        .bind(algorithm)
        .bind(age.as_secs_f64())
        .bind(folded.contains(&ChainNet::Matic).then_some(100_i64))
        .bind(folded.contains(&ChainNet::Ethereum).then_some(100_i64))
        .execute(pool)
        .await
        .unwrap();
    }

    const DAY: Duration = Duration::from_secs(24 * 3600);
    const HOUR: Duration = Duration::from_secs(3600);

    /// `nets`, each published at block 100, as [`published_networks`]
    /// answers them.
    fn at(nets: &[ChainNet]) -> Vec<(ChainNet, i64)> {
        nets.iter().map(|net| (*net, 100)).collect()
    }

    /// One [`scheduled_pass`] with both networks published, whose rebuild
    /// only records that it ran and answers `skipped`; one not skipped writes
    /// the meta row over the networks it was handed, as the real one does.
    /// The wait it returned and whether it rebuilt.
    async fn pass(pool: &PgPool, jitter: Duration, skipped: Option<&str>) -> (Duration, bool) {
        pass_over(pool, jitter, skipped, &ChainNet::ALL).await
    }

    /// [`pass`] with the `published` networks only.
    async fn pass_over(
        pool: &PgPool,
        jitter: Duration,
        skipped: Option<&str>,
        published: &[ChainNet],
    ) -> (Duration, bool) {
        let called = std::cell::Cell::new(false);
        let (wait, pass) = scheduled_pass(pool, DAY, jitter, &at(published), || async {
            called.set(true);
            if skipped.is_none() {
                built_over(pool, ALGORITHM, Duration::ZERO, published).await;
            }
            Ok(RebuildOutcome {
                skipped: skipped.map(str::to_string),
                ..Default::default()
            })
        })
        .await
        .unwrap();
        assert_eq!(matches!(pass, Pass::Rebuilt(_)), called.get());
        (wait, called.get())
    }

    fn near(wait: Duration, expected: Duration, slack: Duration) -> bool {
        wait + Duration::from_secs(60) >= expected
            && wait <= expected + slack + Duration::from_secs(60)
    }

    /// A restart one hour after a build: the pass at start does not rebuild,
    /// and waits for the rest of the interval (plus at most the jitter).
    #[tokio::test]
    async fn a_fresh_build_is_not_rebuilt_at_start() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        built(&pool, ALGORITHM, HOUR).await;
        let (wait, rebuilt) = pass(&pool, Duration::ZERO, None).await;
        assert!(!rebuilt);
        assert!(near(wait, DAY - HOUR, Duration::ZERO), "{wait:?}");
        let (wait, rebuilt) = pass(&pool, REBUILD_JITTER, None).await;
        assert!(!rebuilt);
        assert!(near(wait, DAY - HOUR, REBUILD_JITTER), "{wait:?}");
        pool.close().await;
    }

    /// A build older than the interval, or none at all, is rebuilt by the
    /// first pass, which then waits the whole interval.
    #[tokio::test]
    async fn a_stale_or_missing_build_is_rebuilt() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        assert_eq!(pass(&pool, REBUILD_JITTER, None).await, (DAY, true));
        built(&pool, ALGORITHM, DAY + HOUR).await;
        assert_eq!(pass(&pool, REBUILD_JITTER, None).await, (DAY, true));
        pool.close().await;
    }

    /// A build by another algorithm is rebuilt however fresh it is.
    #[tokio::test]
    async fn a_build_by_another_algorithm_is_rebuilt() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        built(&pool, "co-ownership-holdings-v0", Duration::from_secs(60)).await;
        assert_eq!(pass(&pool, REBUILD_JITTER, None).await, (DAY, true));
        pool.close().await;
    }

    /// A due pass whose rebuild was skipped (no published nft index yet, or
    /// another replica rebuilding) tries again after the floor, not a day.
    #[tokio::test]
    async fn a_skipped_rebuild_is_retried_after_the_floor() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        assert_eq!(
            pass(&pool, REBUILD_JITTER, Some("another replica is rebuilding")).await,
            (MIN_REBUILD_INTERVAL, true)
        );
        pool.close().await;
    }

    /// A build made while only Polygon's nft index was published: fresh as
    /// long as Ethereum's is not, but looked at again within the floor (no
    /// jitter), and rebuilt as soon as Ethereum's publishes.
    #[tokio::test]
    async fn a_network_published_after_the_build_is_folded_in_soon() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        built_over(&pool, ALGORITHM, HOUR, &[ChainNet::Matic]).await;
        assert_eq!(
            pass_over(&pool, REBUILD_JITTER, None, &[ChainNet::Matic]).await,
            (MIN_REBUILD_INTERVAL, false)
        );
        assert_eq!(
            pass_over(&pool, Duration::ZERO, None, &ChainNet::ALL).await,
            (DAY, true)
        );
        pool.close().await;
    }

    /// A rebuild that completes while only Polygon's nft index is published
    /// is looked at again within the floor, not a day later: the wait comes
    /// from the meta row it wrote. A row that still says a rebuild is due
    /// after one completed waits the floor too.
    #[tokio::test]
    async fn a_rebuild_that_left_a_network_out_is_looked_at_again_soon() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        assert_eq!(
            pass_over(&pool, REBUILD_JITTER, None, &[ChainNet::Matic]).await,
            (MIN_REBUILD_INTERVAL, true)
        );
        assert_eq!(
            pass_over(&pool, REBUILD_JITTER, None, &[ChainNet::Matic]).await,
            (MIN_REBUILD_INTERVAL, false),
            "still only Polygon: looked at again, not rebuilt"
        );
        built(&pool, ALGORITHM, DAY + HOUR).await;
        let (wait, pass) =
            scheduled_pass(&pool, DAY, REBUILD_JITTER, &at(&ChainNet::ALL), || async {
                Ok(RebuildOutcome::default())
            })
            .await
            .unwrap();
        assert_eq!(
            (wait, matches!(pass, Pass::Rebuilt(_))),
            (MIN_REBUILD_INTERVAL, true),
            "a row left stale: the floor"
        );
        pool.close().await;
    }

    /// Leaves the nft cursor of `net` walked to `last`, published at `folded`
    /// `age` ago, on chain `chain_id`.
    async fn nft_cursor(
        pool: &PgPool,
        net: ChainNet,
        last: i64,
        folded: Option<i64>,
        age: Duration,
        chain_id: i64,
    ) {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ('nft', $1, 0, $2, $3, $3, timezone('UTC', now()) - make_interval(secs => $4), true, $5) \
             ON CONFLICT (indexer, network) DO UPDATE SET last_block = EXCLUDED.last_block, \
                 fold_through = EXCLUDED.fold_through, folded_block = EXCLUDED.folded_block, \
                 folded_at = EXCLUDED.folded_at, chain_id = EXCLUDED.chain_id",
        )
        .bind(net.db_name())
        .bind(last)
        .bind(folded)
        .bind(age.as_secs_f64())
        .bind(chain_id)
        .execute(pool)
        .await
        .unwrap();
    }

    /// The networks come from the publish marker: a network whose walk has
    /// gone ahead of its last fold still counts, at the block it published;
    /// one never published, or published longer ago than the ready window,
    /// does not.
    #[tokio::test]
    async fn published_networks_reads_the_publish_marker() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let read = || async { published_networks(&pool, Catalogue::Mainnet).await.unwrap() };
        let mainnet = |net: ChainNet| net.chain_id();
        assert_eq!(read().await, vec![]);
        nft_cursor(
            &pool,
            ChainNet::Matic,
            120,
            Some(100),
            Duration::ZERO,
            mainnet(ChainNet::Matic),
        )
        .await;
        nft_cursor(
            &pool,
            ChainNet::Ethereum,
            50,
            None,
            Duration::ZERO,
            mainnet(ChainNet::Ethereum),
        )
        .await;
        assert_eq!(
            read().await,
            vec![(ChainNet::Matic, 100)],
            "Polygon's walk is ahead of its fold; Ethereum never published"
        );
        nft_cursor(
            &pool,
            ChainNet::Ethereum,
            50,
            Some(50),
            Duration::ZERO,
            mainnet(ChainNet::Ethereum),
        )
        .await;
        assert_eq!(
            read().await,
            vec![(ChainNet::Ethereum, 50), (ChainNet::Matic, 100)]
        );
        nft_cursor(
            &pool,
            ChainNet::Matic,
            120,
            Some(120),
            HOUR,
            mainnet(ChainNet::Matic),
        )
        .await;
        assert_eq!(
            read().await,
            vec![(ChainNet::Ethereum, 50)],
            "Polygon's fold is an hour old"
        );
        pool.close().await;
    }

    /// The chain a cursor must be bound to is the one the catalogue serves on
    /// its network: a testnet node's cursors count there and not on mainnet,
    /// and the other way round. A cursor that cannot be read is an error, not
    /// a network left out.
    #[tokio::test]
    async fn published_networks_checks_the_catalogue_chain_and_fails_on_a_read_error() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        for net in ChainNet::ALL {
            nft_cursor(
                &pool,
                net,
                50,
                Some(50),
                Duration::ZERO,
                net.testnet_chain_id(),
            )
            .await;
        }
        let both = vec![(ChainNet::Ethereum, 50), (ChainNet::Matic, 50)];
        assert_eq!(
            published_networks(&pool, Catalogue::Testnet).await.unwrap(),
            both
        );
        assert_eq!(
            published_networks(&pool, Catalogue::Mainnet).await.unwrap(),
            vec![],
            "a testnet cursor on a mainnet catalogue"
        );
        sqlx::query("ALTER TABLE shop.chain_cursor RENAME TO chain_cursor_away")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            published_networks(&pool, Catalogue::Testnet).await.is_err(),
            "an unreadable cursor"
        );
        pool.close().await;
    }

    #[test]
    fn a_build_is_due_once_the_interval_has_passed() {
        let both = |current, age_secs| {
            Some(LastBuild {
                current,
                age_secs,
                matic: true,
                ethereum: true,
            })
        };
        let all = &ChainNet::ALL[..];
        assert_eq!(due_in(None, DAY, all), None);
        assert_eq!(due_in(both(false, 0.0), DAY, all), None);
        assert_eq!(due_in(both(true, 0.0), DAY, all), Some(NotDue::Until(DAY)));
        assert_eq!(
            due_in(both(true, -5.0), DAY, all),
            Some(NotDue::Until(DAY)),
            "ahead of the clock"
        );
        assert_eq!(
            due_in(both(true, 3600.0), DAY, all),
            Some(NotDue::Until(DAY - HOUR))
        );
        assert_eq!(due_in(both(true, DAY.as_secs_f64()), DAY, all), None);
        assert_eq!(due_in(both(true, f64::MAX), DAY, all), None);
        let matic_only = Some(LastBuild {
            current: true,
            age_secs: 3600.0,
            matic: true,
            ethereum: false,
        });
        let without_ethereum = |wait| Some(NotDue::Recheck(wait, vec![ChainNet::Ethereum]));
        assert_eq!(
            due_in(matic_only, DAY, &[ChainNet::Matic]),
            without_ethereum(MIN_REBUILD_INTERVAL),
            "Ethereum not published yet: looked at again soon"
        );
        assert_eq!(
            due_in(matic_only, DAY, &[]),
            without_ethereum(MIN_REBUILD_INTERVAL),
            "nothing published: still looked at again soon"
        );
        assert_eq!(
            due_in(matic_only, DAY, all),
            None,
            "Ethereum published since"
        );
        assert_eq!(
            due_in(matic_only, Duration::from_secs(3900), &[ChainNet::Matic]),
            without_ethereum(Duration::from_secs(300)),
            "the floor never pushes past the interval"
        );
        let neither = Some(LastBuild {
            current: true,
            age_secs: 3600.0,
            matic: false,
            ethereum: false,
        });
        assert_eq!(
            due_in(neither, DAY, &[]),
            Some(NotDue::Recheck(
                MIN_REBUILD_INTERVAL,
                ChainNet::ALL.to_vec()
            )),
            "a row that names no fold"
        );
    }

    #[test]
    fn the_progress_line_tells_a_whole_build_from_one_that_left_a_network_out() {
        let ten = Duration::from_secs(600);
        assert_eq!(
            progress(DAY, &Pass::NotDue(NotDue::Until(DAY))),
            "the last build is fresh; next check in 86400 s"
        );
        assert_eq!(
            progress(
                ten,
                &Pass::NotDue(NotDue::Recheck(ten, vec![ChainNet::Ethereum]))
            ),
            "the last build left out ethereum; next check in 600 s"
        );
        assert_eq!(
            progress(
                ten,
                &Pass::NotDue(NotDue::Recheck(ten, ChainNet::ALL.to_vec()))
            ),
            "the last build left out ethereum and matic; next check in 600 s"
        );
        assert_eq!(
            progress(
                ten,
                &Pass::Rebuilt(RebuildOutcome {
                    skipped: Some("another replica is rebuilding".into()),
                    ..Default::default()
                })
            ),
            "skipped: another replica is rebuilding"
        );
        assert_eq!(
            progress(
                DAY,
                &Pass::Rebuilt(RebuildOutcome {
                    skipped: None,
                    wallets: 3,
                    items: 2,
                    rows: 1,
                })
            ),
            "1 neighbour rows over 2 items from 3 wallets"
        );
    }

    /// The job as the process attaches it, with the first pass right away. A
    /// stale build goes to the rebuild, which skips while no nft index is
    /// published. Once both are, a fresh build is left alone, and a stale one
    /// is rebuilt (an empty table here) from the blocks the pass read.
    #[tokio::test]
    async fn the_job_checks_the_last_build_before_rebuilding() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let state = job_state(&pool, Catalogue::Mainnet);
        for (age, publish, expected, rebuilt) in [
            (
                DAY + HOUR,
                false,
                "skipped: no network's nft index is published",
                false,
            ),
            (HOUR, true, "the last build is fresh", false),
            (DAY + HOUR, true, "neighbour rows", true),
        ] {
            built(&pool, ALGORITHM, age).await;
            if publish {
                // Polygon's walk is ahead of its fold, as for part of every pass.
                let (matic, ethereum) = (ChainNet::Matic, ChainNet::Ethereum);
                nft_cursor(
                    &pool,
                    matic,
                    120,
                    Some(100),
                    Duration::ZERO,
                    matic.chain_id(),
                )
                .await;
                nft_cursor(
                    &pool,
                    ethereum,
                    50,
                    Some(50),
                    Duration::ZERO,
                    ethereum.chain_id(),
                )
                .await;
            }
            let before = meta(&pool).await;
            let (progress, error) = first_pass(&state, &pool).await;
            assert_eq!(error, None);
            assert!(progress.contains(expected), "{progress}");
            let after = meta(&pool).await;
            if rebuilt {
                assert_ne!(after.0, before.0, "rebuilt");
                assert_eq!(
                    (after.1, after.2),
                    (Some(100), Some(50)),
                    "the published blocks the pass read"
                );
            } else {
                assert_eq!(after, before, "nothing was rebuilt");
            }
        }
        pool.close().await;
    }

    /// A testnet node's job reads its cursors on the testnet chains, and a
    /// pass that cannot read them fails rather than building without them.
    #[tokio::test]
    async fn the_job_reads_the_catalogue_chains_and_fails_on_a_cursor_error() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let state = job_state(&pool, Catalogue::Testnet);
        assert_eq!(state.settings.catalogue(), Catalogue::Testnet);
        built(&pool, ALGORITHM, DAY + HOUR).await;
        for net in ChainNet::ALL {
            nft_cursor(
                &pool,
                net,
                70,
                Some(70),
                Duration::ZERO,
                net.testnet_chain_id(),
            )
            .await;
        }
        let (progress, error) = first_pass(&state, &pool).await;
        assert_eq!(error, None);
        assert!(progress.contains("neighbour rows"), "{progress}");
        let (_, matic, ethereum) = meta(&pool).await;
        assert_eq!(
            (matic, ethereum),
            (Some(70), Some(70)),
            "built on the testnet cursors"
        );

        built(&pool, ALGORITHM, DAY + HOUR).await;
        let before = meta(&pool).await;
        sqlx::query("ALTER TABLE shop.chain_cursor RENAME TO chain_cursor_away")
            .execute(&pool)
            .await
            .unwrap();
        let (_, error) = first_pass(&state, &pool).await;
        let error = error.expect("the pass failed");
        assert!(error.contains("reading the nft index cursors"), "{error}");
        assert_eq!(meta(&pool).await, before, "nothing was rebuilt");
        pool.close().await;
    }

    /// The marketplace state `spawn_job` reads, with the nft index on and
    /// the chains of `catalogue` configured.
    fn job_state(pool: &PgPool, catalogue: Catalogue) -> Arc<MarketplaceState> {
        let mut settings = crate::market::Settings::for_tests();
        settings.market.indexes.nft_enabled = true;
        settings.market.indexes.chain_id_ethereum = catalogue.chain_id(ChainNet::Ethereum);
        settings.market.indexes.chain_id_matic = catalogue.chain_id(ChainNet::Matic);
        Arc::new(MarketplaceState::new(
            pool.clone(),
            crate::http::Outbound::for_tests(),
            settings,
        ))
    }

    /// The meta row's `built_at` and source blocks (Polygon, Ethereum).
    async fn meta(pool: &PgPool) -> (chrono::NaiveDateTime, Option<i64>, Option<i64>) {
        sqlx::query_as(
            "SELECT built_at, source_folded_block_matic, source_folded_block_ethereum \
             FROM shop.item_neighbors_meta WHERE id = 1",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    /// Runs the job as `spawn_job` attaches it, under a lease and with the
    /// first pass right away, until that pass ends: its progress line and
    /// its error.
    async fn first_pass(state: &Arc<MarketplaceState>, pool: &PgPool) -> (String, Option<String>) {
        let jobs = crate::jobs::Jobs::with_leases(
            pool.clone(),
            crate::jobs::LeaseSettings {
                namespace: format!("test-{}", uuid::Uuid::new_v4().simple()),
                ..Default::default()
            },
        )
        .with_first_pass_now(true);
        spawn_job(state, &jobs);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let ended = loop {
            let report = jobs.report();
            let job = report.iter().find(|j| j.name == "item-neighbours").unwrap();
            if job.passes >= 1 {
                break (
                    job.progress.clone().unwrap_or_default(),
                    job.last_error.clone(),
                );
            }
            assert!(tokio::time::Instant::now() < deadline, "no pass in 20 s");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        jobs.shutdown(Duration::from_secs(5)).await;
        ended
    }

    /// Not a contract: `CATALYST_NEIGHBOURS_BENCH_DATABASE_URL` names a
    /// disposable database whose `shop.nft` holds the holdings to rebuild
    /// over (Polygon only, as published at block 1). Prints the wall time of
    /// one rebuild and the process's peak RSS (`VmHWM`, Linux only).
    #[tokio::test]
    #[ignore]
    async fn bench_the_rebuild_over_a_populated_nft_table() {
        let Ok(url) = std::env::var("CATALYST_NEIGHBOURS_BENCH_DATABASE_URL") else {
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .unwrap();
        let hwm = || {
            std::fs::read_to_string("/proc/self/status")
                .unwrap()
                .lines()
                .find(|l| l.starts_with("VmHWM"))
                .unwrap_or("")
                .to_string()
        };
        println!("before: {}", hwm());
        let started = std::time::Instant::now();
        let out = super::rebuild_from(&pool, &["matic".to_string()], Some(1), None)
            .await
            .unwrap();
        println!(
            "rebuild: {:?} in {:.1} s; after: {}",
            out,
            started.elapsed().as_secs_f64(),
            hwm()
        );
    }
}
