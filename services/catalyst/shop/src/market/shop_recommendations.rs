//! Shop recommendations implementation.

use super::*;
use crate::market::trending_sales::{ItemKey, SignalSale};

/// Windowed sale count and settled volume per item, on its own network.
pub fn aggregate_sales(sales: &[SignalSale]) -> HashMap<ItemKey, SaleSignal> {
    let mut out: HashMap<ItemKey, SaleSignal> = HashMap::new();
    for sale in sales {
        if sale.contract_address.is_empty() || sale.item_id.is_empty() {
            continue;
        }
        let entry = out.entry(sale.item()).or_default();
        entry.sales += 1;
        entry.volume = entry.volume.saturating_add(sale.wei());
    }
    out
}

/// The trending slots of a page of `first`: the first 60% by sale count, the
/// rest by volume.
fn trending_slots(first: i64) -> (usize, usize) {
    let first_f = f64::from(crate::market::casts::clamp_i32(first));
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a share of `first`, which fits i32"
    )]
    let sales_slots = (first_f * TRENDING_SALES_CUT).ceil() as i64;
    (
        crate::market::casts::page(sales_slots),
        crate::market::casts::page(first - sales_slots),
    )
}

/// What the trending orders compare of an item: its signal, then its
/// contract, item ID and network name, which break ties.
#[derive(Clone, Copy)]
struct RankKey<'a> {
    signal: &'a SaleSignal,
    contract: &'a str,
    item: &'a str,
    network: &'a str,
}

impl<'a> RankKey<'a> {
    fn of_key(key: &'a ItemKey, signal: &'a SaleSignal) -> Self {
        let (network, contract, item) = key;
        Self {
            signal,
            contract,
            item,
            network,
        }
    }

    fn ties(self, other: Self) -> std::cmp::Ordering {
        self.contract
            .cmp(other.contract)
            .then(self.item.cmp(other.item))
            .then(self.network.cmp(other.network))
    }

    /// The sales order: sale count, then volume, both descending.
    fn by_sales(self, other: Self) -> std::cmp::Ordering {
        other
            .signal
            .sales
            .cmp(&self.signal.sales)
            .then(other.signal.volume.cmp(&self.signal.volume))
            .then(self.ties(other))
    }

    /// The volume order: volume, then sale count, both descending.
    fn by_volume(self, other: Self) -> std::cmp::Ordering {
        other
            .signal
            .volume
            .cmp(&self.signal.volume)
            .then(other.signal.sales.cmp(&self.signal.sales))
            .then(self.ties(other))
    }
}

/// An item's signal key: its network, contract and item ID.
fn unified_item_key(i: &UnifiedItem) -> ItemKey {
    (
        i.network.db_name().to_string(),
        i.contract_address.clone(),
        i.item_id.clone().unwrap_or_default(),
    )
}

/// The old two-pass ranking over the hydrated rows: the first 60% of the
/// slots by sale count, the rest by volume among what that pass left. Only
/// rows the signal holds rank: a row of the other network at the same
/// contract and item ID has no sales of its own.
pub fn rank_trending(
    items: Vec<UnifiedItem>,
    signals: &HashMap<ItemKey, SaleSignal>,
    first: i64,
) -> Vec<TrendingItem> {
    let mut items: Vec<(ItemKey, UnifiedItem)> = items
        .into_iter()
        .map(|i| (unified_item_key(&i), i))
        .filter(|(k, _)| signals.contains_key(k))
        .collect();
    let (sales_slots, volume_slots) = trending_slots(first);
    items.sort_by(|(a, _), (b, _)| {
        RankKey::of_key(a, &signals[a]).by_sales(RankKey::of_key(b, &signals[b]))
    });
    let rest = items.split_off(sales_slots.min(items.len()));
    let mut by_sales = items;
    let mut by_volume = rest;
    by_volume.sort_by(|(a, _), (b, _)| {
        RankKey::of_key(a, &signals[a]).by_volume(RankKey::of_key(b, &signals[b]))
    });
    by_volume.truncate(volume_slots);
    by_sales.extend(by_volume);
    by_sales.truncate(crate::market::casts::page(first));
    by_sales
        .into_iter()
        .map(|(key, item)| TrendingItem {
            item,
            trending_sales: signals[&key].sales,
        })
        .collect()
}

/// The signalled keys [`rank_trending`] needs hydrated, chosen round by
/// round. Its answer over a set of hydrated rows depends on two prefixes
/// only:
/// - the first `sales_slots` available keys in sales order;
/// - the first `volume_slots` available keys in volume order, skipping those
///   sales picks.
///
/// Once every key up to both cut-offs has been checked, more rows change
/// nothing: the answer equals the answer over every key. Each round takes
/// the next keys of each order still open, twice as many as the round
/// before (from `2 × first`), so a signal of `n` keys takes at most
/// `2 + log2(n / (2 × first) + 1)` rounds whatever is sold out.
pub(super) struct TrendingRounds<'a> {
    by_sales: Vec<&'a ItemKey>,
    by_volume: Vec<&'a ItemKey>,
    sales_slots: usize,
    volume_slots: usize,
    checked: HashSet<&'a ItemKey>,
    available: HashSet<ItemKey>,
    round_size: usize,
    rounds: usize,
}

impl<'a> TrendingRounds<'a> {
    pub(super) fn new(signals: &'a HashMap<ItemKey, SaleSignal>, first: i64) -> Self {
        let (sales_slots, volume_slots) = trending_slots(first);
        let rank = |k: &&'a ItemKey| RankKey::of_key(k, &signals[*k]);
        let mut by_sales: Vec<&ItemKey> = signals.keys().collect();
        by_sales.sort_by(|a, b| rank(a).by_sales(rank(b)));
        let mut by_volume = by_sales.clone();
        by_volume.sort_by(|a, b| rank(a).by_volume(rank(b)));
        Self {
            by_sales,
            by_volume,
            sales_slots,
            volume_slots,
            checked: HashSet::new(),
            available: HashSet::new(),
            round_size: (2 * (sales_slots + volume_slots)).max(1),
            rounds: 0,
        }
    }

    /// Whether the sales prefix, and then the volume prefix, still has an
    /// unchecked key before its cut-off. The volume prefix is decided only
    /// once the sales picks are.
    fn open(&self) -> (bool, bool) {
        let mut picked: HashSet<&ItemKey> = HashSet::new();
        for &key in &self.by_sales {
            if picked.len() == self.sales_slots {
                break;
            }
            if !self.checked.contains(key) {
                return (true, false);
            }
            if self.available.contains(key) {
                picked.insert(key);
            }
        }
        let mut found = 0;
        for &key in &self.by_volume {
            if found == self.volume_slots {
                break;
            }
            if picked.contains(key) {
                continue;
            }
            if !self.checked.contains(key) {
                return (false, true);
            }
            if self.available.contains(key) {
                found += 1;
            }
        }
        (false, false)
    }

    /// The keys to hydrate next, or `None` once the answer is decided. The
    /// first round reads both orders; a later one, each order still open.
    pub(super) fn next_batch(&mut self) -> Option<Vec<ItemKey>> {
        let (sales_open, volume_open) = self.open();
        if !sales_open && !volume_open {
            return None;
        }
        let first_round = self.rounds == 0;
        let mut batch: Vec<&ItemKey> = Vec::new();
        if sales_open {
            take_unchecked(
                &self.by_sales,
                &mut self.checked,
                self.round_size,
                &mut batch,
            );
        }
        if volume_open || first_round {
            take_unchecked(
                &self.by_volume,
                &mut self.checked,
                self.round_size,
                &mut batch,
            );
        }
        self.rounds += 1;
        self.round_size = self.round_size.saturating_mul(2);
        let mut batch: Vec<ItemKey> = batch.into_iter().cloned().collect();
        batch.sort_unstable();
        Some(batch)
    }

    /// Records a round's rows: the keys that answered are available.
    pub(super) fn hydrated(&mut self, rows: &[UnifiedItem]) {
        self.available.extend(rows.iter().map(unified_item_key));
    }
}

/// Moves the first `n` unchecked keys of `order` into `batch`, checked.
fn take_unchecked<'a>(
    order: &[&'a ItemKey],
    checked: &mut HashSet<&'a ItemKey>,
    n: usize,
    batch: &mut Vec<&'a ItemKey>,
) {
    let next: Vec<&'a ItemKey> = order
        .iter()
        .copied()
        .filter(|k| !checked.contains(k))
        .take(n)
        .collect();
    for key in next {
        checked.insert(key);
        batch.push(key);
    }
}

/// What the trending rounds read a batch of keys' rows with. Every batch
/// of one hydration must read the same snapshot, or the rounds can
/// disagree.
pub(super) trait HydrateKeys {
    type Error;
    async fn hydrate(&mut self, keys: Vec<ItemKey>) -> Result<Vec<UnifiedItem>, Self::Error>;
}

/// The rows [`rank_trending`] ranks `signals` from, hydrated by `hydrator`
/// in [`TrendingRounds`].
pub(super) async fn hydrate_trending<H: HydrateKeys>(
    signals: &HashMap<ItemKey, SaleSignal>,
    first: i64,
    hydrator: &mut H,
) -> Result<Vec<UnifiedItem>, H::Error> {
    let mut rounds = TrendingRounds::new(signals, first);
    let mut items = Vec::new();
    while let Some(batch) = rounds.next_batch() {
        let rows = hydrator.hydrate(batch).await?;
        rounds.hydrated(&rows);
        items.extend(rows);
    }
    Ok(items)
}

/// Personal rows the rail needs before it calls itself personalised.
pub(super) const MIN_PERSONAL_ROWS: usize = 4;
const MAX_SEEDS: usize = 20;
/// Favourites have their own budget: a browsing session's seeds must not
/// push the deliberate signal out of the profile.
const MAX_FAVORITES: i64 = 20;
pub(super) const MAX_EQUIPPED: usize = 30;
const MAX_EXCLUDE: usize = 20;
const MAX_HELD_SEEDS: i64 = 200;

/// Where a profile item came from, which decides both its weight and the
/// reason a row it explains gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeedSource {
    Owned,
    Favorite,
    Equipped,
    Seed,
}

impl SeedSource {
    /// Relative to a holding: what the avatar wears and what the caller saved
    /// say what it likes now; a viewed or carted seed is weaker intent.
    fn weight(self) -> f64 {
        match self {
            SeedSource::Equipped => 1.5,
            SeedSource::Favorite => 1.2,
            SeedSource::Owned => 1.0,
            SeedSource::Seed => 0.8,
        }
    }

    /// A seed was looked at, never held, so it never reads "because you have".
    pub(super) fn reason(self) -> &'static str {
        match self {
            SeedSource::Owned => "co_owned",
            SeedSource::Favorite => "favorite_similar",
            SeedSource::Equipped => "equipped_similar",
            SeedSource::Seed => "seed_similar",
        }
    }
}

/// `<contract>-<itemId>` validated rather than trusted (it reaches SQL).
fn normalize_item_id(value: &str) -> Option<String> {
    let (contract, item) = value.trim().rsplit_once('-')?;
    (super::super::is_valid_eth_address(contract)
        && !item.is_empty()
        && item.bytes().all(|b| b.is_ascii_digit()))
    .then(|| format!("{}-{item}", contract.to_lowercase()))
}

/// `urn:decentraland:{matic,amoy}:collections-v2:<contract>:<itemId>` as the
/// `<contract>-<itemId>` id; base avatars and anything else are no taste signal.
pub(super) fn urn_to_item_id(urn: &str) -> Option<String> {
    let rest = urn.trim().strip_prefix("urn:decentraland:")?;
    let rest = rest
        .strip_prefix("matic:")
        .or_else(|| rest.strip_prefix("amoy:"))?;
    let (contract, item) = rest.strip_prefix("collections-v2:")?.split_once(':')?;
    normalize_item_id(&format!("{contract}-{item}"))
}

/// A profile entry pinned to its network: `<network>:<contract>-<itemId>`.
/// The two networks' contracts can share an address, so an item is its
/// network, contract and item ID.
fn item_key(network: &str, id: &str) -> String {
    format!("{network}:{id}")
}

/// A bounded, de-duplicated list of profile entries, each value in either
/// spelling. A `collections-v2` URN names its network (Polygon) and gives a
/// pinned [`item_key`]; a bare `<contract>-<itemId>` names none and stays
/// bare, for [`resolve_profile`] to read Polygon's item first.
pub(super) fn item_id_values(p: &Params, key: &str, cap: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in p
        .get_list(key, &[])
        .into_iter()
        .flat_map(|v| v.split(',').map(str::to_string).collect::<Vec<_>>())
    {
        let id = if value.contains(':') {
            urn_to_item_id(&value).map(|id| item_key("matic", &id))
        } else {
            normalize_item_id(&value)
        };
        if let Some(id) = id.filter(|id| !out.contains(id)) {
            out.push(id);
        }
        if out.len() >= cap {
            break;
        }
    }
    out
}

/// One entry per item, keeping its strongest signal rather than the sum, so
/// an item owned, favourited and worn cannot crowd out everything else.
pub(super) fn build_profile(
    owned: &[String],
    favorites: &[String],
    equipped: &[String],
    seeds: &[String],
) -> Vec<(String, SeedSource)> {
    let mut best: Vec<(String, SeedSource)> = Vec::new();
    let sources = [
        (owned, SeedSource::Owned),
        (favorites, SeedSource::Favorite),
        (equipped, SeedSource::Equipped),
        (seeds, SeedSource::Seed),
    ];
    for (ids, source) in sources {
        for id in ids {
            match best.iter_mut().find(|(have, _)| have == id) {
                Some(entry) if source.weight() > entry.1.weight() => entry.1 = source,
                Some(_) => {}
                None => best.push((id.clone(), source)),
            }
        }
    }
    best
}

/// A neighbour hydrated for the re-rank.
#[derive(Debug, Clone)]
pub(super) struct RailCandidate {
    pub(super) id: String,
    pub(super) collection: String,
    pub(super) creator: String,
    pub(super) sub_category: String,
    pub(super) is_wearable: bool,
    pub(super) trigger: Option<String>,
    pub(super) score: f64,
}

/// Per collection, per creator: co-ownership is strongest inside a drop, so
/// score order alone fills the rail from one collection.
const MAX_PER_COLLECTION: usize = 2;
const MAX_PER_CREATOR: usize = 3;
/// Rows one profile item may explain: three "because you have X" read as one
/// recommendation repeated, whatever the items are.
const MAX_PER_TRIGGER: usize = 2;
/// The wearable share when the profile implies none.
const DEFAULT_WEARABLE_RATIO: f64 = 0.7;

/// Re-ranks the scored head into the rail: caps per collection, creator and
/// explaining item, a wearable/emote mix following the profile, and no two
/// rows of one sub-category in a row. Relaxed in tiers when supply is short
/// (first the run-breaking, then the caps, finally pure score order), since a
/// short rail is the worst of the three.
pub(super) fn rerank_for_diversity(
    candidates: Vec<RailCandidate>,
    limit: usize,
    wearable_ratio: f64,
) -> Vec<RailCandidate> {
    let mut ordered = candidates;
    // A tie is broken by the wire `contract-itemId`, then the network, so
    // the order is the one the ids alone gave, whatever order they came in.
    let wire = |id: &str| id.split_once(':').map_or(id, |(_, wire)| wire).to_string();
    ordered.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| wire(&a.id).cmp(&wire(&b.id)))
            .then_with(|| a.id.cmp(&b.id))
    });
    let ratio = if wearable_ratio.is_finite() && wearable_ratio > 0.0 {
        wearable_ratio
    } else {
        DEFAULT_WEARABLE_RATIO
    };
    let limit_f = f64::from(u32::try_from(limit).unwrap_or(u32::MAX));
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a finite, positive product; `as` saturates"
    )]
    let wearable_target = (limit_f * ratio).round() as usize;
    let emote_target = limit.saturating_sub(wearable_target);
    let mut picked: Vec<RailCandidate> = Vec::new();
    let mut per_collection: HashMap<String, usize> = HashMap::new();
    let mut per_creator: HashMap<String, usize> = HashMap::new();
    let mut per_trigger: HashMap<String, usize> = HashMap::new();
    let (mut wearables, mut emotes) = (0usize, 0usize);
    let mut last_sub_category: Option<String> = None;
    for tier in 0..3 {
        for candidate in &ordered {
            if picked.len() >= limit {
                return picked;
            }
            if picked.iter().any(|p| p.id == candidate.id) {
                continue;
            }
            if tier < 2 {
                let count = |m: &HashMap<String, usize>, k: &str| m.get(k).copied().unwrap_or(0);
                let exceeds_mix = if candidate.is_wearable {
                    wearables >= wearable_target && emotes < emote_target
                } else {
                    emotes >= emote_target && wearables < wearable_target
                };
                if (!candidate.collection.is_empty()
                    && count(&per_collection, &candidate.collection) >= MAX_PER_COLLECTION)
                    || (!candidate.creator.is_empty()
                        && count(&per_creator, &candidate.creator) >= MAX_PER_CREATOR)
                    || candidate
                        .trigger
                        .as_deref()
                        .is_some_and(|t| count(&per_trigger, t) >= MAX_PER_TRIGGER)
                    || exceeds_mix
                    || (tier == 0
                        && !candidate.sub_category.is_empty()
                        && last_sub_category.as_deref() == Some(candidate.sub_category.as_str()))
                {
                    continue;
                }
            }
            *per_collection
                .entry(candidate.collection.clone())
                .or_default() += 1;
            *per_creator.entry(candidate.creator.clone()).or_default() += 1;
            if let Some(trigger) = &candidate.trigger {
                *per_trigger.entry(trigger.clone()).or_default() += 1;
            }
            if candidate.is_wearable {
                wearables += 1;
            } else {
                emotes += 1;
            }
            last_sub_category =
                (!candidate.sub_category.is_empty()).then(|| candidate.sub_category.clone());
            picked.push(candidate.clone());
        }
    }
    picked
}

/// Each profile entry's item, pinned to its network, with whether it is a
/// wearable, keyed by the entry. A pinned [`item_key`] reads that network's
/// item; a bare `<contract>-<itemId>` (a favourite, a seed or an equipped
/// id: picks and the request name no network) reads Polygon's first, then
/// Ethereum's. An entry whose item the catalogue lacks is left out.
async fn resolve_profile<'a>(
    conn: &mut sqlx::PgConnection,
    entries: impl Iterator<Item = &'a String>,
) -> Result<HashMap<String, (String, bool)>, ApiError> {
    let (mut raws, mut nets, mut contracts, mut items) = (vec![], vec![], vec![], vec![]);
    for entry in entries {
        let (network, id) = entry.split_once(':').unwrap_or(("", entry));
        let Some((contract, item)) = id.rsplit_once('-') else {
            continue;
        };
        if !raws.contains(entry) {
            raws.push(entry.clone());
            nets.push(network.to_string());
            contracts.push(contract.to_string());
            items.push(item.to_string());
        }
    }
    let rows = sqlx::query(
        "SELECT DISTINCT ON (s.raw) s.raw, i.network, i.contract_address, i.item_id::text AS item_id, i.item_type \
         FROM UNNEST($1::text[], $2::text[], $3::text[], $4::text[]) AS s(raw, network, contract_address, item_id) \
         JOIN shop.items i ON i.contract_address = s.contract_address AND i.item_id = s.item_id::numeric \
           AND (s.network = '' OR i.network = s.network) \
         ORDER BY s.raw, i.network DESC",
    )
    .bind(&raws)
    .bind(&nets)
    .bind(&contracts)
    .bind(&items)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let id = format!(
                "{}-{}",
                r.get::<String, _>("contract_address"),
                r.get::<String, _>("item_id")
            );
            let wearable = !opt::<String>(r, "item_type")
                .unwrap_or_default()
                .to_lowercase()
                .starts_with("emote");
            (
                r.get::<String, _>("raw"),
                (item_key(&r.get::<String, _>("network"), &id), wearable),
            )
        })
        .collect())
}

/// `/v3/catalog/suggested`: the co-ownership neighbours (`neighbours`) of a
/// weighted profile (the items the wallet holds, the caller's favourites,
/// the `equipped` ids or URNs, the request's `seeds`), minus the profile and
/// `exclude`, hydrated through the same item core as the grid and re-ranked
/// for variety, with the reason naming the item that contributed most
/// (`co_owned`, `favorite_similar`, `equipped_similar`, `seed_similar`); the
/// trending floor fills the rest. Fewer than four personal rows, or no
/// neighbours build yet, answer the floor alone (`personalized: false`).
/// The signature is optional and unlocks exactly the favourites, read only
/// for the address it proves (and only when `address` is absent or that
/// same one; a signed caller naming nobody means themselves). The old rail's
/// content neighbours and taste blend are not carried.
pub(super) async fn personal_rows(
    state: &MarketplaceState,
    read: &mut super::super::catalogue::CatalogueRead,
    p: &Params<'_>,
    verified: Option<&str>,
    filters: &UnifiedCatalogFilters,
    rate: ManaUsdRate,
    limit: usize,
) -> Result<Vec<SuggestedItem>, ApiError> {
    let wallet = p
        .get_address("address", true, None)
        .map(|w| w.to_lowercase());
    let favorites_for = verified.filter(|v| wallet.as_deref().is_none_or(|w| w == *v));
    let profile_for = wallet.as_deref().or(verified);
    let requested = item_id_values(p, "seeds", MAX_SEEDS);
    let equipped = item_id_values(p, "equipped", MAX_EQUIPPED);
    let exclude = item_id_values(p, "exclude", MAX_EXCLUDE);
    let held = match profile_for {
        Some(w) => super::super::neighbours::held_items(&mut *read.tx, w, MAX_HELD_SEEDS).await?,
        None => Vec::new(),
    };
    let held_keys: Vec<String> = held
        .iter()
        .map(|(n, c, i)| item_key(n, &format!("{c}-{i}")))
        .collect();
    let favorites: Vec<String> = match favorites_for {
        Some(address) => match super::super::lists::get_picks_by_list_id(
            &mut *read.tx,
            super::super::lists::DEFAULT_LIST_ID,
            Some(address),
            MAX_FAVORITES,
            0,
        )
        .await
        {
            Ok((picks, _)) => picks
                .iter()
                .filter_map(|pick| normalize_item_id(&pick.item_id))
                .collect(),
            Err(ApiError::Database(e)) if super::super::nft_reads::cancelled(&e) => {
                return Err(e.into());
            }
            Err(e) => {
                tracing::warn!(error = ?e, "suggestions: could not read favorites");
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    let resolved = resolve_profile(
        &mut read.tx,
        held_keys
            .iter()
            .chain(&favorites)
            .chain(&equipped)
            .chain(&requested),
    )
    .await?;
    let keyed = |entries: &[String]| -> Vec<String> {
        entries
            .iter()
            .filter_map(|e| resolved.get(e).map(|(key, _)| key.clone()))
            .collect()
    };
    let profile = build_profile(
        &keyed(&held_keys),
        &keyed(&favorites),
        &keyed(&equipped),
        &keyed(&requested),
    );
    if profile.is_empty() {
        return Ok(Vec::new());
    }
    let is_wearable: HashMap<&str, bool> = resolved
        .values()
        .map(|(key, wearable)| (key.as_str(), *wearable))
        .collect();
    let mut seeds: Vec<(String, String, String, f64)> = Vec::new();
    let (mut wearable_weight, mut total_weight) = (0.0f64, 0.0f64);
    for (key, source) in &profile {
        let Some((network, (contract, item))) = key
            .split_once(':')
            .and_then(|(n, id)| Some((n, id.rsplit_once('-')?)))
        else {
            continue;
        };
        total_weight += source.weight();
        if is_wearable.get(key.as_str()).copied().unwrap_or(true) {
            wearable_weight += source.weight();
        }
        seeds.push((
            network.to_string(),
            contract.to_string(),
            item.to_string(),
            source.weight(),
        ));
    }
    let wearable_ratio = if total_weight > 0.0 {
        wearable_weight / total_weight
    } else {
        0.0
    };
    // The request's bare exclusions leave out both networks' items; the
    // profile's, pinned, only its own network's.
    let mut skip: Vec<String> = exclude;
    skip.extend(profile.iter().map(|(key, _)| key.clone()));
    // Every item the wallet holds stays out, not only the holdings its
    // seeds were drawn from.
    let scored = super::super::neighbours::weighted_neighbours_of(
        &mut *read.tx,
        &seeds,
        &skip,
        profile_for,
        crate::market::casts::len_i64(limit * 3),
    )
    .await?;
    if scored.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<ItemKey> = scored
        .iter()
        .filter_map(|s| {
            let (contract, item) = s.id.rsplit_once('-')?;
            Some((s.network.clone(), contract.to_string(), item.to_string()))
        })
        .collect();
    let hydrated = super::items_by_keys(state, read, &keys, filters, rate).await?;
    let by_key: HashMap<String, &UnifiedItem> = hydrated
        .iter()
        .map(|i| {
            let id = format!(
                "{}-{}",
                i.contract_address,
                i.item_id.clone().unwrap_or_default()
            );
            (item_key(i.network.db_name(), &id), i)
        })
        .collect();
    let candidates: Vec<RailCandidate> = scored
        .iter()
        .filter_map(|s| {
            let id = item_key(&s.network, &s.id);
            let item = by_key.get(&id)?;
            Some(RailCandidate {
                id,
                collection: item_key(item.network.db_name(), &item.contract_address),
                creator: item.creator.clone(),
                sub_category: format!(
                    "{}:{}",
                    item.category,
                    item.wearable_category.clone().unwrap_or_default()
                ),
                is_wearable: item.category != "emote",
                trigger: Some(item_key(&s.seed_network, &s.seed)),
                score: s.score,
            })
        })
        .collect();
    Ok(rerank_for_diversity(candidates, limit, wearable_ratio)
        .into_iter()
        .filter_map(|c| {
            let item = (*by_key.get(&c.id)?).clone();
            let source = profile
                .iter()
                .find(|(key, _)| Some(key) == c.trigger.as_ref())
                .map(|(_, s)| *s)
                .unwrap_or(SeedSource::Seed);
            Some(SuggestedItem {
                item,
                reason: SuggestionReason {
                    kind: source.reason(),
                    // The wire names the seed by its `contract-itemId`.
                    item_id: c
                        .trigger
                        .and_then(|key| key.split_once(':').map(|(_, id)| id.to_string())),
                    creator: None,
                },
                score: c.score,
            })
        })
        .collect())
}
