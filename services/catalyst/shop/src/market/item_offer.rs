//! The item offers (`shop.item_offer`): what the grouped item reads (the
//! catalogue grid, the home rails) will read instead of verifying every
//! open trade per request.
//!
//! - **The decision.** [`refresh`] stores every offer today's grouped read
//!   could serve, decided by the open-trade builder in the item decision
//!   mode (`catalog::item_offers_decision_cte`): expiry at a cutoff, both
//!   networks' trades checked as listable on a build cursor, NFT orders kept
//!   on their static clauses with their token's `shop.nft` facts, and none
//!   of the clock, the trades floor, the trade-events publication, NFT
//!   ownership, coupons or the MANA rate, which the reader applies. Item
//!   orders (USD-pegged MANA and ERC-20 MANA), NFT orders received in
//!   USD-pegged MANA, and CollectionStore items; legacy MANA resales are not
//!   stored.
//! - **What owes a refresh.** The schema's triggers journal verdict,
//!   cancellation, item and collection writes into `shop.item_offer_dirty`;
//!   the listing-legs drain of each network copies every identity it
//!   consumes into the same journal, in its own transaction
//!   ([`copy_consumed`]).
//! - **The refresh** is its own fleet-wide job ([`spawn`]). It consumes the
//!   journal under its lock, maps each entry to the item keys it can change
//!   ([`mapped_keys_sql`]), re-decides only those keys and publishes the
//!   rows that differ, comparing whole rows; a `rebuild`, a state of another
//!   version or decision, or more than [`FULL_BUILD_PAST_KEYS`] keys
//!   re-decides every key. The published `cutoff` never moves back.
//!
//! The grouped item reads (`shop::item_offers_read`) and the items grid's
//! winners read them only while `ITEM_OFFER_READS` serves them
//! ([`reads_served`]), each through the [`gate`] on its own snapshot;
//! otherwise they read live.

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use super::catalog::{ITEM_ID_SHIFT, ItemKeysSql, served_chains, uint_or_null};
use super::chain_walk::ChainNet;

/// The version of the decision the offers are built by: the refresh
/// rebuilds offers another version built, and an older version's refresh
/// stands down while this one runs. Bump it, and the fingerprint's pin,
/// whenever the decision statement changes ([`decision_sha256`]).
pub const VERSION: i32 = 2;

/// How far before the refresh's clock an offer must have expired to be left
/// out (`cutoff`). A reader whose clock precedes the cutoff reads live, so
/// the margin only absorbs clock skew between the hosts.
const CUTOFF_MARGIN_MS: i64 = 10 * 60 * 1000;

/// Past this many mapped keys, a refresh re-decides every key: one keyed
/// statement costs about its keys' rows, and a full build about 86k buffers
/// on dcl.dev (2026-12), which a thousand keys' rows approach.
pub(crate) const FULL_BUILD_PAST_KEYS: usize = 1_000;

/// How often the refresh job runs: as often as the legs drains whose copies
/// it consumes. A pass with nothing owed reads the journal and records
/// itself.
const REFRESH_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// The longest wait between failed refresh passes (1, 2, 4, 8, then every
/// 10 s). The legs drains keep their own cadence meanwhile.
const REFRESH_BACKOFF: std::time::Duration = std::time::Duration::from_secs(10);

/// The columns of an offer, in `shop.item_offer`'s and the staging table's
/// spelling.
const OFFER_COLUMNS: &str = "source, acquisition, network_key, contract_address, item_id, trade_id, sent_asset_id, \
    received_asset_id, network, chain_id, type, signer, trade_contract, created_at, expires_at, effective_since, \
    mirrored_from, mirrored_at, verdict_block, contract_address_sent, received_asset_type, amount_received, token_id, \
    token_num, nft_present, nft_owner, nft_transferred_block, name, image, rarity, item_type, category, body_shapes, \
    emote_loop, emote_has_sound, emote_has_geometry, emote_outcome_type, creator, available, approved, store_minter, \
    price, item_created_at, item_chain_id";

/// The item's columns of an offer, from `shop.items i`, in
/// [`OFFER_COLUMNS`]' order.
const ITEM_COLUMNS: &str = "i.name, i.image, i.rarity, i.item_type, i.category, i.body_shapes, i.emote_loop, \
    i.emote_has_sound, i.emote_has_geometry, i.emote_outcome_type, i.creator, i.available, \
    i.search_is_collection_approved AS approved, i.search_is_store_minter AS store_minter, i.price, \
    i.created_at AS item_created_at, i.chain_id AS item_chain_id";

/// The decision: every offer, or with `keyed` only those of the item keys
/// bound as `$2` (networks), `$3` (contracts) and `$4` (item IDs, canonical
/// decimal), three `text[]` of one length. `$1` is the cutoff. Trade rows
/// are the decision rows of `unified_trades` whose item is mirrored and, for
/// an item order, in supply; store rows are the items a CollectionStore
/// offers (`shop::store_items_predicate`), as the grouped read's branches
/// take them.
pub(crate) fn decision_sql(keyed: bool) -> String {
    let keys = keyed.then_some(ItemKeysSql {
        networks: "$2",
        contracts: "$3",
        items: "$4",
    });
    let key_filter = if keyed {
        " AND (i.network, i.contract_address, i.item_id) IN (\
         SELECT k.network, k.contract_address, k.item_id::numeric \
         FROM unnest($2::text[], $3::text[], $4::text[]) AS k(network, contract_address, item_id))"
    } else {
        ""
    };
    format!(
        "WITH {trades} \
         SELECT CASE WHEN u.received_asset_type = {usd} THEN 'native' ELSE 'legacy' END::text AS source, \
                'trade'::text AS acquisition, i.network AS network_key, i.contract_address, i.item_id, \
                u.id AS trade_id, u.sent_asset_id, u.received_asset_id, u.network::text AS network, \
                u.chain_id::integer AS chain_id, u.type::text AS type, u.signer::varchar(42) AS signer, \
                u.trade_contract::text AS trade_contract, u.created_at, u.expires_at, u.effective_since, u.mirrored_from, \
                u.mirrored_at, u.verdict_block, u.contract_address_sent::varchar(42) AS contract_address_sent, \
                u.received_asset_type, u.amount_received::numeric(78,0) AS amount_received, u.token_id::text AS token_id, \
                u.token_num, u.nft_present, u.nft_owner::varchar(42) AS nft_owner, u.nft_transferred_block, {ITEM_COLUMNS} \
         FROM unified_trades u JOIN shop.items i ON {item_key} \
         WHERE {available}{key_filter} \
         UNION ALL \
         SELECT 'legacy', 'store', i.network, i.contract_address, i.item_id, NULL, NULL, NULL, NULL, NULL, NULL, NULL, \
                NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, {ITEM_COLUMNS} \
         FROM shop.items i WHERE {store}{key_filter}",
        trades = super::catalog::item_offers_decision_cte("$1", keys),
        usd = crate::types::ASSET_TYPE_USD_PEGGED_MANA,
        item_key = super::shop::TRADE_ITEM_KEY,
        available = super::shop::TRADE_ITEM_AVAILABLE,
        store = super::shop::store_items_predicate(),
    )
}

/// The SHA-256 of the full decision statement ([`decision_sql`]): it
/// inlines the watched deployments, the served chains, `ITEM_ID_SHIFT` and
/// the unpriced sentinel, so a state whose fingerprint differs was decided
/// by another rule, and is rebuilt.
fn compute_sha256() -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(decision_sql(false).as_bytes()))
}

/// The only process input to the full decision is the served chain pair.
/// Before installation it can still change from the mainnet defaults, so
/// cache only after the first successful `install_served_chains`.
pub(crate) fn decision_sha256() -> std::borrow::Cow<'static, str> {
    static INSTALLED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if super::catalog::served_chains_installed() {
        std::borrow::Cow::Borrowed(INSTALLED.get_or_init(compute_sha256))
    } else {
        std::borrow::Cow::Owned(compute_sha256())
    }
}

/// The item keys the journal entries bound as arrays (`$1` kind, `$2`
/// network, `$3` trade, `$4` asset, `$5` contract, `$6` token, `$7` item, of
/// one length) can change the decision of, at the cutoff `$8`:
/// - `item`: its key;
/// - `collection`: the keys of its stored item orders, and of its legs open
///   at the cutoff that the decision accepts (`trade_listing_legs_offer_item`);
/// - `trade`, and an `asset`'s current trade and the trades of the legs that
///   held it: the keys of the offers the trade fed, and the key of its sent
///   leg while it is open at the cutoff and is an item order or an NFT order
///   not received in ERC-20 MANA;
/// - `asset`: the keys of the offers it fed;
/// - `nft`: the keys of the stored NFT offers on that token, and the token's
///   item while an accepted NFT order open at the cutoff sells it.
///
/// A trade not drained into the legs yet is covered by the legs journal,
/// whose drain copies it here. Uncapped: the refresh maps every entry it
/// consumes (a reader's mapping caps its own reads).
pub(crate) fn mapped_keys_sql() -> String {
    let token_num = uint_or_null("sent_erc721.token_id");
    let item_num = uint_or_null("sent_item.item_id");
    let shift = ITEM_ID_SHIFT;
    format!(
        "WITH d AS MATERIALIZED ( \
           SELECT * FROM unnest($1::text[], $2::text[], $3::uuid[], $4::uuid[], $5::text[], $6::text[], $7::text[]) \
             AS d(kind, network, trade_id, asset_id, contract_address, token_id, item_id)), \
         named AS MATERIALIZED ( \
           SELECT d.trade_id AS id FROM d WHERE d.kind = 'trade' \
           UNION SELECT a.trade_id FROM d JOIN shop.trade_assets a ON a.id = d.asset_id WHERE d.kind = 'asset' \
           UNION SELECT l.trade_id FROM d JOIN shop.trade_listing_legs l ON l.sent_asset_id = d.asset_id \
                 WHERE d.kind = 'asset' \
           UNION SELECT l.trade_id FROM d JOIN shop.trade_listing_legs l ON l.received_asset_id = d.asset_id \
                 WHERE d.kind = 'asset') \
         SELECT DISTINCT k.network_key, k.contract_address::text, k.item_id::text FROM ( \
           SELECT d.network AS network_key, d.contract_address, d.item_id::numeric AS item_id FROM d WHERE d.kind = 'item' \
           UNION ALL \
           SELECT o.network_key, o.contract_address, o.item_id FROM d \
           JOIN shop.item_offer o ON o.network_key = d.network AND o.contract_address = d.contract_address \
                AND o.acquisition = 'trade' AND o.type = 'public_item_order' \
           WHERE d.kind = 'collection' \
           UNION ALL \
           SELECT lower(l.network), l.contract_address_sent, l.item_id FROM d \
           JOIN shop.trade_listing_legs l ON lower(l.network) = d.network AND l.contract_address_sent = d.contract_address \
                AND l.expires_at > $8 AND (l.type = 'public_item_order' OR l.received_asset_type <> 1) \
           WHERE d.kind = 'collection' \
           UNION ALL \
           SELECT o.network_key, o.contract_address, o.item_id FROM named n \
           JOIN shop.item_offer o ON o.trade_id = n.id AND o.acquisition = 'trade' \
           UNION ALL \
           SELECT lower(t.network), sent.contract_address, COALESCE({item_num}, div({token_num}, {shift}::numeric)) \
           FROM named n JOIN shop.trades t ON t.id = n.id \
           JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent' \
           LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id \
           LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id \
           WHERE t.expires_at > $8 AND (t.type = 'public_item_order' OR (t.type = 'public_nft_order' AND EXISTS ( \
                   SELECT 1 FROM shop.trade_assets recv WHERE recv.trade_id = t.id AND recv.direction = 'received' \
                     AND recv.asset_type <> 1))) \
           UNION ALL \
           SELECT o.network_key, o.contract_address, o.item_id FROM d \
           JOIN shop.item_offer o ON o.acquisition = 'trade' AND (o.sent_asset_id = d.asset_id OR o.received_asset_id = d.asset_id) \
           WHERE d.kind = 'asset' \
           UNION ALL \
           SELECT o.network_key, o.contract_address, o.item_id FROM d \
           JOIN shop.item_offer o ON o.network_key = d.network AND o.contract_address_sent = d.contract_address \
                AND o.token_num = d.token_id::numeric \
           WHERE d.kind = 'nft' \
           UNION ALL \
           SELECT d.network, d.contract_address, div(d.token_id::numeric, {shift}::numeric) FROM d \
           WHERE d.kind = 'nft' AND EXISTS ( \
             SELECT 1 FROM shop.trade_listing_legs l \
             WHERE lower(l.network) = d.network AND l.contract_address_sent = d.contract_address \
               AND l.item_id = div(d.token_id::numeric, {shift}::numeric) AND l.expires_at > $8 \
               AND (l.type = 'public_item_order' OR l.received_asset_type <> 1) \
               AND l.type = 'public_nft_order' AND l.token_num = d.token_id::numeric) \
         ) k(network_key, contract_address, item_id) \
         WHERE k.item_id IS NOT NULL AND k.contract_address IS NOT NULL AND k.network_key IN ('ethereum', 'matic')"
    )
}

const REFRESHES: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_offer_refreshes_total",
    "Refreshes of the item offers that published (by reason) or stood down.",
    Some(dcl_metrics::Unit::Count),
    &["reason"],
);

const REFRESH_FAILURES: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_offer_refresh_failures_total",
    "Refresh passes of the item offers that failed and rolled back.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

const COPIED: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_offer_copied_total",
    "Identities the listing-legs drains copied into the item offers' journal, by kind.",
    Some(dcl_metrics::Unit::Count),
    &["kind"],
);

const KEYS_REDECIDED: dcl_metrics::CounterFamily<0> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_offer_keys_redecided_total",
    "Item keys a keyed refresh of the item offers re-decided.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

const JOURNAL_ENTRIES: dcl_metrics::GaugeFamily<0> = dcl_metrics::GaugeFamily::new(
    "catalyst_shop_item_offer_journal_entries",
    "Journal entries the last refresh pass of the item offers consumed.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

const HEAP_PAGES: dcl_metrics::GaugeFamily<0> = dcl_metrics::GaugeFamily::new(
    "catalyst_shop_item_offer_heap_pages",
    "Heap pages of shop.item_offer after the last publication: what every grouped read will scan.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

const NFT_OFFERS: dcl_metrics::GaugeFamily<0> = dcl_metrics::GaugeFamily::new(
    "catalyst_shop_item_offer_nft_offers",
    "Stored NFT offers after the last publication: each costs every grouped read its token's checks.",
    Some(dcl_metrics::Unit::Count),
    &[],
);

/// The offers' metric families, declared in the index process's registry.
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    REFRESHES.descriptor,
    REFRESH_FAILURES.descriptor,
    COPIED.descriptor,
    KEYS_REDECIDED.descriptor,
    JOURNAL_ENTRIES.descriptor,
    HEAP_PAGES.descriptor,
    NFT_OFFERS.descriptor,
];

/// What a refresh did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refreshed {
    /// Nothing owed: no entry was consumed, or none maps to a key.
    Idle,
    /// Every key was re-decided, for `reason` (`state`, `rebuild` or
    /// `keys`); `offers` are stored.
    Built { reason: &'static str, offers: u64 },
    /// The keys the journal named were re-decided (`keys` of them).
    Keyed { keys: u64 },
    /// A newer version owns the offers: nothing consumed or written.
    StoodDown,
}

/// Refreshes the offers ([`refresh_at`]) with the cutoff
/// [`CUTOFF_MARGIN_MS`] before this host's clock.
pub async fn refresh(pool: &PgPool) -> anyhow::Result<Refreshed> {
    let now = chrono::Utc::now().timestamp_millis() - CUTOFF_MARGIN_MS;
    let cutoff = chrono::DateTime::from_timestamp_millis(now)
        .unwrap_or_default()
        .naive_utc();
    refresh_at(pool, cutoff, AfterStaging::Publish).await
}

/// Spawns the refresh as the fleet-wide job `item-offer-refresh`, every
/// [`REFRESH_EVERY`], apart from the legs drains (`trade_listing::spawn`):
/// a held refresh lock or a slow decision delays only the offers. The
/// drains' copies stay in their own transactions, so nothing they consumed
/// is lost while the refresh waits.
pub fn spawn(jobs: &crate::jobs::Jobs, pool: PgPool) -> tokio_util::sync::CancellationToken {
    jobs.spawn_periodic_leased(
        "item-offer-refresh",
        crate::jobs::PeriodicCfg::every(REFRESH_EVERY).with_error_backoff(REFRESH_BACKOFF),
        move |_| {
            let pool = pool.clone();
            async move { refresh_pass(&pool).await }
        },
    )
}

/// One pass of the job: [`refresh`], its failure counted and returned, so
/// the job runner reports it and waits its backoff.
async fn refresh_pass(pool: &PgPool) -> anyhow::Result<()> {
    match refresh(pool).await {
        Ok(_) => Ok(()),
        Err(e) => {
            REFRESH_FAILURES.handle([]).increment(1);
            Err(e.context("item offers: the refresh failed"))
        }
    }
}

/// What a refresh does between staging and publishing.
pub(crate) enum AfterStaging {
    /// Publishes.
    Publish,
    /// Stops with an error, rolling everything back (tests).
    #[cfg(test)]
    Fail,
    /// Signals `staged`, waits for `resume`, then publishes (tests: a
    /// refresh held between its decision and its publication).
    #[cfg(test)]
    Wait {
        staged: std::sync::Arc<tokio::sync::Notify>,
        resume: std::sync::Arc<tokio::sync::Notify>,
    },
}

/// The consumed journal, as the arrays [`mapped_keys_sql`] binds.
#[derive(Default)]
struct Batch {
    entries: i64,
    rebuild: bool,
    kinds: Vec<String>,
    networks: Vec<Option<String>>,
    trades: Vec<Option<Uuid>>,
    assets: Vec<Option<Uuid>>,
    contracts: Vec<Option<String>>,
    tokens: Vec<Option<String>>,
    items: Vec<Option<String>>,
}

/// One refresh at the cutoff `c_pass`, in its own READ COMMITTED
/// transaction, under `shop.item_offer`'s lock from consuming the journal to
/// publishing (two refreshes never interleave, so an older decision never
/// lands over a newer one):
///
/// 1. consumes `shop.item_offer_dirty` with one `DELETE … RETURNING`;
/// 2. stands down, rolling back, while a newer version's refresh or legs
///    drain ran within `trade_listing::NEWER_STALE_AFTER`;
/// 3. re-decides every key on a `rebuild`, a missing state or one of
///    another version, decision fingerprint or served chains, or more than
///    [`FULL_BUILD_PAST_KEYS`] mapped keys; otherwise only the keys the
///    entries map to at `c_pass` ([`mapped_keys_sql`]), in later statements
///    (a snapshot no older than the batch's);
/// 4. stages the candidates in one statement ([`stage_candidates`]), then
///    deletes the stored rows of those keys that no candidate equals in
///    every column (and any row of a candidate's trade leg under another
///    key), inserts the candidates no stored row equals ([`publish_sql`]),
///    both at a new generation when any row changes, and sets the state's
///    `cutoff` to the greater of its own and `c_pass`.
///
/// Mapping at `c_pass` is sound because the publication's cutoff is at or
/// after it. An entry committed after step 1 stays for the next refresh. A
/// failure rolls everything back, the consumed entries included.
pub(crate) async fn refresh_at(
    pool: &PgPool,
    c_pass: NaiveDateTime,
    after_staging: AfterStaging,
) -> anyhow::Result<Refreshed> {
    let (eth, matic) = served_chains();
    let fingerprint = decision_sha256();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', '5s', true), set_config('statement_timeout', '300s', true)",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('shop.item_offer', 0))")
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(
        "WITH gone AS (DELETE FROM shop.item_offer_dirty \
                       RETURNING kind, network, trade_id, asset_id, contract_address, token_id, item_id) \
         SELECT count(*) AS entries, COALESCE(bool_or(kind = 'rebuild'), false) AS rebuild, \
                COALESCE(array_agg(kind), '{}') AS kinds, COALESCE(array_agg(network), '{}') AS networks, \
                COALESCE(array_agg(trade_id), '{}') AS trades, COALESCE(array_agg(asset_id), '{}') AS assets, \
                COALESCE(array_agg(contract_address::text), '{}') AS contracts, \
                COALESCE(array_agg(token_id::text), '{}') AS tokens, COALESCE(array_agg(item_id::text), '{}') AS items \
         FROM gone",
    )
    .fetch_one(&mut *tx)
    .await?;
    let batch = Batch {
        entries: row.try_get("entries")?,
        rebuild: row.try_get("rebuild")?,
        kinds: row.try_get("kinds")?,
        networks: row.try_get("networks")?,
        trades: row.try_get("trades")?,
        assets: row.try_get("assets")?,
        contracts: row.try_get("contracts")?,
        tokens: row.try_get("tokens")?,
        items: row.try_get("items")?,
    };
    #[allow(clippy::cast_precision_loss, reason = "a bounded count")]
    JOURNAL_ENTRIES.handle([]).set(batch.entries as f64);
    // Under the lock, after consuming: a newer version's worker owns the
    // offers while its legs drain or its refresh ran within
    // `trade_listing::NEWER_STALE_AFTER`. Rolling back leaves what this pass
    // consumed, and the state that worker wrote, to it.
    let superseded: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.trade_listing_state WHERE predicate_version > $1 \
                        AND drained_at > timezone('UTC', clock_timestamp()) - make_interval(secs => $3)) \
             OR EXISTS (SELECT 1 FROM shop.item_offer_state WHERE version > $2 \
                        AND refreshed_at > timezone('UTC', clock_timestamp()) - make_interval(secs => $3))",
    )
    .bind(super::trade_listing::PREDICATE_VERSION)
    .bind(VERSION)
    .bind(super::trade_listing::NEWER_STALE_AFTER.as_secs_f64())
    .fetch_one(&mut *tx)
    .await?;
    if superseded {
        tx.rollback().await?;
        REFRESHES.handle(["stood_down"]).increment(1);
        return Ok(Refreshed::StoodDown);
    }
    let state = sqlx::query(
        "SELECT version, decision_sha256, ethereum_chain_id, matic_chain_id, generation FROM shop.item_offer_state",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let current = match &state {
        Some(s) => {
            s.try_get::<i32, _>("version")? == VERSION
                && s.try_get::<String, _>("decision_sha256")? == fingerprint
                && s.try_get::<i64, _>("ethereum_chain_id")? == eth
                && s.try_get::<i64, _>("matic_chain_id")? == matic
        }
        None => false,
    };
    let generation: Option<i64> = match &state {
        Some(s) => Some(s.try_get("generation")?),
        None => None,
    };
    let (reason, keys) = if !current {
        ("state", None)
    } else if batch.rebuild {
        ("rebuild", None)
    } else if batch.entries == 0 {
        (record_idle(&mut tx).await?, None)
    } else {
        let keys: Vec<(String, String, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(mapped_keys_sql()))
                .bind(&batch.kinds)
                .bind(&batch.networks)
                .bind(&batch.trades)
                .bind(&batch.assets)
                .bind(&batch.contracts)
                .bind(&batch.tokens)
                .bind(&batch.items)
                .bind(c_pass)
                .fetch_all(&mut *tx)
                .await?;
        if keys.is_empty() {
            (record_idle(&mut tx).await?, None)
        } else if keys.len() > FULL_BUILD_PAST_KEYS {
            ("keys", None)
        } else {
            ("journal", Some(keys))
        }
    };
    if reason == "idle" {
        tx.commit().await?;
        return Ok(Refreshed::Idle);
    }
    let staged = stage_candidates(&mut tx, c_pass, keys.as_deref()).await?;
    match after_staging {
        AfterStaging::Publish => {}
        #[cfg(test)]
        AfterStaging::Fail => anyhow::bail!("the refresh was stopped after staging"),
        #[cfg(test)]
        AfterStaging::Wait { staged, resume } => {
            staged.notify_one();
            resume.notified().await;
        }
    }
    let publish = publish_sql(keys.is_some());
    let mut deleted = match &keys {
        None => sqlx::query(sqlx::AssertSqlSafe(publish.stale))
            .execute(&mut *tx)
            .await?
            .rows_affected(),
        Some(keys) => {
            let (networks, contracts, items) = split_keys(keys);
            sqlx::query(sqlx::AssertSqlSafe(publish.stale))
                .bind(&networks)
                .bind(&contracts)
                .bind(&items)
                .execute(&mut *tx)
                .await?
                .rows_affected()
        }
    };
    if let Some(moved) = publish.moved {
        deleted += sqlx::query(sqlx::AssertSqlSafe(moved))
            .execute(&mut *tx)
            .await?
            .rows_affected();
    }
    let new = publish.new;
    let inserting: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) {new}")))
        .fetch_one(&mut *tx)
        .await?;
    // No row changes when every stored row in scope equals one candidate
    // and every candidate one row: the generation stays.
    let generation = match generation {
        Some(generation) if deleted == 0 && inserting == 0 => generation,
        _ => {
            sqlx::query_scalar::<_, i64>("SELECT nextval('shop.item_offer_generation')")
                .fetch_one(&mut *tx)
                .await?
        }
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.item_offer ({OFFER_COLUMNS}, generation) SELECT {columns}, $1 {new}",
        columns = OFFER_COLUMNS
            .split(',')
            .map(|c| format!("n.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", "),
    )))
    .bind(generation)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO shop.item_offer_state (singleton, version, decision_sha256, ethereum_chain_id, matic_chain_id, cutoff, \
                                            built_at, refreshed_at, generation, base_generation) \
         VALUES (true, $1, $2, $3, $4, $5, timezone('UTC', clock_timestamp()), timezone('UTC', clock_timestamp()), $6, $6) \
         ON CONFLICT (singleton) DO UPDATE SET version = EXCLUDED.version, decision_sha256 = EXCLUDED.decision_sha256, \
             ethereum_chain_id = EXCLUDED.ethereum_chain_id, matic_chain_id = EXCLUDED.matic_chain_id, \
             cutoff = GREATEST(shop.item_offer_state.cutoff, EXCLUDED.cutoff), \
             built_at = CASE WHEN $7 THEN EXCLUDED.built_at ELSE shop.item_offer_state.built_at END, \
             refreshed_at = EXCLUDED.refreshed_at, generation = EXCLUDED.generation",
    )
    .bind(VERSION)
    .bind(fingerprint.as_ref())
    .bind(eth)
    .bind(matic)
    .bind(c_pass)
    .bind(generation)
    .bind(keys.is_none())
    .execute(&mut *tx)
    .await?;
    let sizes = sqlx::query(
        "SELECT pg_relation_size('shop.item_offer') / current_setting('block_size')::bigint AS pages, \
                (SELECT count(*) FROM shop.item_offer WHERE token_num IS NOT NULL) AS nft_offers",
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    let pages: i64 = sizes.try_get("pages")?;
    let nft_offers: i64 = sizes.try_get("nft_offers")?;
    #[allow(clippy::cast_precision_loss, reason = "bounded counts")]
    {
        HEAP_PAGES.handle([]).set(pages as f64);
        NFT_OFFERS.handle([]).set(nft_offers as f64);
    }
    REFRESHES.handle([reason]).increment(1);
    Ok(match keys {
        None => Refreshed::Built {
            reason,
            offers: staged,
        },
        Some(keys) => {
            let keys = u64::try_from(keys.len()).unwrap_or(u64::MAX);
            KEYS_REDECIDED.handle([]).increment(keys);
            Refreshed::Keyed { keys }
        }
    })
}

/// Records an idle pass of this version (`refreshed_at`), which an older
/// version's refresh reads before it stands down; answers `idle`. Only once
/// the last record is `trade_listing::HEARTBEAT_EVERY` old: a fresher one
/// matches no row, and a pass that consumed nothing writes nothing.
async fn record_idle(conn: &mut PgConnection) -> sqlx::Result<&'static str> {
    sqlx::query(
        "UPDATE shop.item_offer_state SET refreshed_at = timezone('UTC', clock_timestamp()) \
         WHERE version = $1 AND refreshed_at < timezone('UTC', clock_timestamp()) - make_interval(secs => $2)",
    )
    .bind(VERSION)
    .bind(super::trade_listing::HEARTBEAT_EVERY.as_secs_f64())
    .execute(conn)
    .await?;
    Ok("idle")
}

/// The keys as the three `text[]` the keyed statements bind.
fn split_keys(keys: &[(String, String, String)]) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut networks = Vec::with_capacity(keys.len());
    let mut contracts = Vec::with_capacity(keys.len());
    let mut items = Vec::with_capacity(keys.len());
    for (n, c, i) in keys {
        networks.push(n.clone());
        contracts.push(c.clone());
        items.push(i.clone());
    }
    (networks, contracts, items)
}

/// Stages a publication's candidates in `item_offer_next`, dropped at
/// commit: every offer decided at `c_pass`, or the keys' offers. Answers
/// how many.
///
/// It analyzes them, so the publication is planned on their real count. An
/// unanalyzed temporary table is planned at a page's worth of rows: a keyed
/// pass's few candidates would be hashed against a scan of the whole of
/// `shop.item_offer`, rather than probing `item_offer_key` once each.
pub(crate) async fn stage_candidates(
    conn: &mut PgConnection,
    c_pass: NaiveDateTime,
    keys: Option<&[(String, String, String)]>,
) -> sqlx::Result<u64> {
    let staging = format!(
        "CREATE TEMP TABLE item_offer_next ON COMMIT DROP AS {}",
        decision_sql(keys.is_some())
    );
    let staged = match keys {
        None => sqlx::query(sqlx::AssertSqlSafe(staging))
            .bind(c_pass)
            .execute(&mut *conn)
            .await?
            .rows_affected(),
        Some(keys) => {
            let (networks, contracts, items) = split_keys(keys);
            sqlx::query(sqlx::AssertSqlSafe(staging))
                .bind(c_pass)
                .bind(&networks)
                .bind(&contracts)
                .bind(&items)
                .execute(&mut *conn)
                .await?
                .rows_affected()
        }
    };
    sqlx::query("ANALYZE item_offer_next")
        .execute(&mut *conn)
        .await?;
    Ok(staged)
}

/// A publication's statements, over the candidates staged in
/// `item_offer_next` ([`stage_candidates`]).
pub(crate) struct PublishSql {
    /// Deletes the stored rows no candidate equals: every one (a full
    /// build), or the keys' (`$1` networks, `$2` contracts, `$3` items).
    pub(crate) stale: String,
    /// Keyed only: deletes the stored rows of a candidate's trade leg under
    /// another key (a leg sells one item, so there it is stale), kept when a
    /// candidate equals it.
    pub(crate) moved: Option<String>,
    /// The `FROM … WHERE` of the candidates no stored row equals.
    pub(crate) new: String,
}

/// The publication's statements for a full build or a keyed pass. Each
/// pairs rows by [`same_offer_sql`], so a full build's are hash anti joins
/// and a keyed pass's read `shop.item_offer` through its indexes: their work
/// grows with the keys, not with the table.
pub(crate) fn publish_sql(keyed: bool) -> PublishSql {
    let keys = if keyed {
        " AND (o.network_key, o.contract_address, o.item_id) IN (\
         SELECT k.network, k.contract_address, k.item_id::numeric \
         FROM unnest($1::text[], $2::text[], $3::text[]) AS k(network, contract_address, item_id))"
    } else {
        ""
    };
    PublishSql {
        stale: format!(
            "DELETE FROM shop.item_offer o WHERE NOT EXISTS (SELECT 1 FROM item_offer_next n WHERE {same}){keys}",
            same = same_offer_sql("o", "n"),
        ),
        moved: keyed.then(|| {
            format!(
                "DELETE FROM shop.item_offer o USING item_offer_next n \
                 WHERE o.acquisition = 'trade' AND n.acquisition = 'trade' AND o.trade_id = n.trade_id \
                   AND o.sent_asset_id = n.sent_asset_id AND o.received_asset_id = n.received_asset_id \
                   AND (o.network_key, o.contract_address, o.item_id) \
                       IS DISTINCT FROM (n.network_key, n.contract_address, n.item_id) \
                   AND NOT EXISTS (SELECT 1 FROM item_offer_next m WHERE {same})",
                same = same_offer_sql("o", "m"),
            )
        }),
        new: format!(
            "FROM item_offer_next n WHERE NOT EXISTS (SELECT 1 FROM shop.item_offer o WHERE {same})",
            same = same_offer_sql("o", "n"),
        ),
    }
}

/// `a` and `b` hold the same offer in every column ([`OFFER_COLUMNS`]).
///
/// The key comes first, with `=`: its columns are NOT NULL in both
/// `shop.item_offer` and the candidates (from `shop.items`' primary key),
/// so there `=` means `IS NOT DISTINCT FROM`. Unlike the row comparison, it
/// can drive a hash join or `item_offer_key`; on the row comparison alone
/// every pairing is a nested loop over both sides, quadratic for a full
/// build.
fn same_offer_sql(a: &str, b: &str) -> String {
    let side = |p: &str| {
        OFFER_COLUMNS
            .split(',')
            .map(|c| format!("{p}.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ")
    };
    format!(
        "{a}.network_key = {b}.network_key AND {a}.contract_address = {b}.contract_address \
         AND {a}.item_id = {b}.item_id AND ROW({}) IS NOT DISTINCT FROM ROW({})",
        side(a),
        side(b)
    )
}

/// A legs drain's copy, in its transaction (`trade_listing::drain`), for
/// the network it drained: every trade its batch names, every leg id and
/// `shop.nft` key it consumed (`nfts`: contract and token pairs), or one
/// `rebuild` when it rebuilt the legs. Unfiltered: the refresh maps them.
pub(super) async fn copy_consumed(
    conn: &mut PgConnection,
    net: ChainNet,
    trades: &[Uuid],
    assets: &[Uuid],
    nfts: &[(String, String)],
    rebuilt: bool,
) -> sqlx::Result<()> {
    let network = net.db_name();
    if rebuilt {
        sqlx::query("INSERT INTO shop.item_offer_dirty (kind, network) VALUES ('rebuild', $1)")
            .bind(network)
            .execute(&mut *conn)
            .await?;
        COPIED.handle(["rebuild"]).increment(1);
        return Ok(());
    }
    if !trades.is_empty() {
        sqlx::query(
            "INSERT INTO shop.item_offer_dirty (kind, network, trade_id) \
             SELECT 'trade', $1, t FROM unnest($2::uuid[]) t",
        )
        .bind(network)
        .bind(trades)
        .execute(&mut *conn)
        .await?;
        COPIED
            .handle(["trade"])
            .increment(u64::try_from(trades.len()).unwrap_or(u64::MAX));
    }
    if !assets.is_empty() {
        sqlx::query(
            "INSERT INTO shop.item_offer_dirty (kind, network, asset_id) \
             SELECT 'asset', $1, a FROM unnest($2::uuid[]) a",
        )
        .bind(network)
        .bind(assets)
        .execute(&mut *conn)
        .await?;
        COPIED
            .handle(["asset"])
            .increment(u64::try_from(assets.len()).unwrap_or(u64::MAX));
    }
    if !nfts.is_empty() {
        let (contracts, tokens): (Vec<&str>, Vec<&str>) =
            nfts.iter().map(|(c, t)| (c.as_str(), t.as_str())).unzip();
        sqlx::query(
            "INSERT INTO shop.item_offer_dirty (kind, network, contract_address, token_id) \
             SELECT 'nft', $1, c, t::numeric FROM unnest($2::text[], $3::text[]) AS k(c, t)",
        )
        .bind(network)
        .bind(&contracts)
        .bind(&tokens)
        .execute(&mut *conn)
        .await?;
        COPIED
            .handle(["nft"])
            .increment(u64::try_from(nfts.len()).unwrap_or(u64::MAX));
    }
    Ok(())
}

/// The most distinct visible journal entries, over the item journal and
/// both networks' legs journal together, a gated read maps; past it the
/// read is live. One change writes several rows (a new trade: its trade and
/// assets on both networks' legs journal, and the drain's copy on the item
/// journal), and a `trade` or `asset` entry maps the same on either
/// network, its id being global, so the gate maps each distinct entry once,
/// with the network of those two kinds left out: a new trade is three.
pub(crate) const GATE_BUDGET: i64 = 8;

/// The most journal rows, over both journals, a gated read scans for its
/// [`GATE_BUDGET`] entries; past it the read is live. At most
/// `trade_listing::REBUILD_PAST`, so a read whose journal clause passes is
/// within the legs gate's own entry bound too.
pub(crate) const JOURNAL_SCAN: i64 = 64;

/// The most item keys a gated read takes live.
pub(crate) const DIRTY_KEYS: i64 = 4;

/// The most rows a gated read takes live: the live keys' open legs rows the
/// partial index holds, plus the journaled trades.
pub(crate) const DIRTY_ROWS: i64 = 16;

/// The most rows each read of an `nft` entry's mapping takes: the token's
/// stored NFT offers, and its item's open accepted legs.
pub(crate) const MAP_ROWS: i64 = 8;

const _: () =
    assert!(GATE_BUDGET <= JOURNAL_SCAN && JOURNAL_SCAN <= super::trade_listing::REBUILD_PAST);

/// Whether the grouped item reads serve the offers: `ITEM_OFFER_READS`
/// (`serve`, `on`, `true`, `yes`, `1`; `off`, `false`, `no`, `0`; any case,
/// as `TRADE_LISTING_LEGS_READS`), read on the first grouped read and kept
/// for the process, so a change needs a restart. Off when unset or set to
/// any other value, which is logged; on in tests, which compare both paths.
/// Off, every grouped read is today's statement.
pub fn reads_served() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        let value = std::env::var("ITEM_OFFER_READS").ok();
        reads_switch(value.as_deref()).unwrap_or_else(|| {
            tracing::warn!(
                value = value.as_deref().unwrap_or_default(),
                "ITEM_OFFER_READS is not a known value: the grouped item reads are today's statement"
            );
            cfg!(test)
        })
    });
    *ON
}

/// [`reads_served`]'s reading of `ITEM_OFFER_READS`: `None` for a value it
/// does not know. Unset is the default: off, on in tests.
fn reads_switch(value: Option<&str>) -> Option<bool> {
    let Some(value) = value else {
        return Some(cfg!(test));
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "serve" | "on" | "true" | "yes" | "1" => Some(true),
        "off" | "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

/// [`reads_switch`], for the tests.
#[cfg(test)]
pub(crate) fn reads_switch_for_tests(value: Option<&str>) -> Option<bool> {
    reads_switch(value)
}

/// What sends a gated read live: a clause of [`gate_sql`] that failed, or
/// the gate's own failure ([`gate`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveReason {
    State,
    TradeEvents,
    LegsState,
    OverJournal,
    OwedRebuild,
    OwedCollection,
    OverKeys,
    OverRows,
    Clock,
    /// The gate's statement failed, other than by a cancel: the read takes
    /// today's statement on the same snapshot.
    GateError,
}

impl LiveReason {
    /// The clauses [`gate_sql`] names, in its order.
    pub(crate) const CLAUSES: [Self; 9] = [
        Self::State,
        Self::TradeEvents,
        Self::LegsState,
        Self::OverJournal,
        Self::OwedRebuild,
        Self::OwedCollection,
        Self::OverKeys,
        Self::OverRows,
        Self::Clock,
    ];

    /// The name [`gate_sql`] gives the reason, and its metric label.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::State => "state",
            Self::TradeEvents => "trade_events",
            Self::LegsState => "legs_state",
            Self::OverJournal => "over_journal",
            Self::OwedRebuild => "owed_rebuild",
            Self::OwedCollection => "owed_collection",
            Self::OverKeys => "over_keys",
            Self::OverRows => "over_rows",
            Self::Clock => "clock",
            Self::GateError => "gate_error",
        }
    }

    /// The clause [`gate_sql`] named `clause`.
    fn of_clause(clause: &str) -> Option<Self> {
        Self::CLAUSES
            .into_iter()
            .find(|reason| reason.label() == clause)
    }
}

/// The path a grouped read took: the offers, or what sent it live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadPath {
    Offers,
    Live(LiveReason),
    /// A read of legacy MANA resales, which the offers do not store.
    LegacySecondary,
    /// The switch is off ([`reads_served`]).
    Off,
}

impl ReadPath {
    /// The path's label on `catalyst_shop_item_offer_reads_total`.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Offers => "offers",
            Self::Live(reason) => reason.label(),
            Self::LegacySecondary => "legacy_secondary",
            Self::Off => "off",
        }
    }
}

const READS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_offer_reads_total",
    "Grouped item reads by path: the offers, or what sent them live.",
    Some(dcl_metrics::Unit::Count),
    &["path"],
);

const WINNER_READS: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    "catalyst_shop_item_winners_reads_total",
    "Items grid winners' reads by path: the stored item offers, or what sent them live.",
    Some(dcl_metrics::Unit::Count),
    &["path"],
);

/// The reads' metric families, declared in the server's registry: the
/// grouped reads' and the items grid winners'.
pub const READ_FAMILIES: &[dcl_metrics::Descriptor] = &[READS.descriptor, WINNER_READS.descriptor];

/// The path an items grid winners' read took: the offers, or what sent it
/// live. Never `legacy_secondary`: the items grid reads no legacy resale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinnersPath {
    Offers,
    Live(LiveReason),
    /// The switch is off ([`reads_served`]).
    Off,
    /// A MANA price filter, which keeps an item by its open order whether or
    /// not it is sold out, when the offers hold no sold-out item's order.
    ManaPrice,
}

impl WinnersPath {
    /// The path's label on `catalyst_shop_item_winners_reads_total`.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Offers => "offers",
            Self::Live(reason) => reason.label(),
            Self::Off => "off",
            Self::ManaPrice => "mana_price",
        }
    }
}

/// Counts one items grid winners' read that answered, on `path`. Its own
/// family, so the grouped reads' share of `offers` keeps its denominator.
pub(super) fn count_winners_read(path: WinnersPath) {
    WINNER_READS.handle([path.label()]).increment(1);
}

/// Counts one grouped read that answered, on `path`.
pub(super) fn count_read(path: ReadPath) {
    READS.handle([path.label()]).increment(1);
}

/// What a grouped read's gate decided on its snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Gate {
    /// The offers serve every key but `live`, whose rows the read takes live
    /// (network, contract, item ID).
    Serve { live: Vec<(String, String, String)> },
    /// The read is today's statement, for this reason.
    Live(LiveReason),
}

/// The keys the visible journal entries `e` (`kind`, `network`, `trade_id`,
/// `asset_id`, `contract_address`, `token_id`, `item_id`) can change the
/// decision of, at the cutoff `c` (an SQL expression), the trades the
/// entries name being `n` (`id`): the refresh's mapping
/// ([`mapped_keys_sql`]), less `collection` (a gated read owes on it) and
/// with each read of an `nft` entry capped at [`MAP_ROWS`] + 1 rows, its
/// token's item mapped whenever the cap is reached.
fn gate_mapping_sql(e: &str, n: &str, c: &str) -> String {
    let token_num = uint_or_null("sent_erc721.token_id");
    let item_num = uint_or_null("sent_item.item_id");
    let shift = ITEM_ID_SHIFT;
    let over = MAP_ROWS + 1;
    let accepted = super::catalog::OFFER_ITEM_LEGS;
    format!(
        "SELECT d.network AS network_key, d.contract_address::text AS contract_address, d.item_id AS item_id \
         FROM {e} d WHERE d.kind = 'item' \
         UNION ALL \
         SELECT o.network_key, o.contract_address, o.item_id FROM {n} n \
         JOIN shop.item_offer o ON o.trade_id = n.id AND o.acquisition = 'trade' \
         UNION ALL \
         SELECT lower(t.network), sent.contract_address, COALESCE({item_num}, div({token_num}, {shift}::numeric)) \
         FROM {n} n JOIN shop.trades t ON t.id = n.id \
         JOIN shop.trade_assets sent ON sent.trade_id = t.id AND sent.direction = 'sent' \
         LEFT JOIN shop.trade_assets_item sent_item ON sent_item.asset_id = sent.id \
         LEFT JOIN shop.trade_assets_erc721 sent_erc721 ON sent_erc721.asset_id = sent.id \
         WHERE t.expires_at > {c} AND (t.type = 'public_item_order' OR (t.type = 'public_nft_order' AND EXISTS ( \
                 SELECT 1 FROM shop.trade_assets recv WHERE recv.trade_id = t.id AND recv.direction = 'received' \
                   AND recv.asset_type <> 1))) \
         UNION ALL \
         SELECT o.network_key, o.contract_address, o.item_id FROM {e} d \
         JOIN shop.item_offer o ON o.acquisition = 'trade' AND (o.sent_asset_id = d.asset_id OR o.received_asset_id = d.asset_id) \
         WHERE d.kind = 'asset' \
         UNION ALL \
         SELECT o.network_key, o.contract_address, o.item_id FROM {e} d \
         CROSS JOIN LATERAL (SELECT o.network_key, o.contract_address, o.item_id FROM shop.item_offer o \
                             WHERE o.network_key = d.network AND o.contract_address_sent = d.contract_address \
                               AND o.token_num = d.token_id LIMIT {over}) o \
         WHERE d.kind = 'nft' \
         UNION ALL \
         SELECT d.network, d.contract_address, div(d.token_id, {shift}::numeric) FROM {e} d \
         WHERE d.kind = 'nft' AND (SELECT count(*) > {MAP_ROWS} OR COALESCE(bool_or(l.sells), false) FROM ( \
             SELECT l.type = 'public_nft_order' AND l.token_num = d.token_id AS sells \
             FROM shop.trade_listing_legs l \
             WHERE lower(l.network) = d.network AND l.contract_address_sent = d.contract_address \
               AND l.item_id = div(d.token_id, {shift}::numeric) AND l.expires_at > {c} AND {accepted} \
             LIMIT {over}) l)"
    )
}

/// The trades the visible journal entries `e` name: a `trade` entry's, an
/// `asset` entry's current trade, and the trades of the legs that held it
/// (both networks' legs, by `trade_listing_legs_sent_asset` and
/// `_received_asset`).
fn gate_named_sql(e: &str) -> String {
    format!(
        "SELECT d.trade_id AS id FROM {e} d WHERE d.kind = 'trade' \
         UNION SELECT a.trade_id FROM {e} d JOIN shop.trade_assets a ON a.id = d.asset_id WHERE d.kind = 'asset' \
         UNION SELECT l.trade_id FROM {e} d JOIN shop.trade_listing_legs l \
               ON l.network_key IN ('ethereum', 'matic') AND l.sent_asset_id = d.asset_id WHERE d.kind = 'asset' \
         UNION SELECT l.trade_id FROM {e} d JOIN shop.trade_listing_legs l \
               ON l.network_key IN ('ethereum', 'matic') AND l.received_asset_id = d.asset_id WHERE d.kind = 'asset'"
    )
}

/// The gate's statement at the read's clock `$1`, on the read's snapshot:
/// the first clause that fails names the path the read takes live, NULL
/// when every one holds; and the keys the read takes live, as three arrays
/// (networks, contracts, item IDs):
/// - `state`: the offers were built by this [`VERSION`], decision
///   ([`decision_sha256`]) and served chains;
/// - `trade_events`: each served network's trade-event log is caught up on
///   its cursor, so no trade's events past the fold need reading;
/// - `legs_state`: both networks' listing legs serve
///   (`trade_listing::gate_ctes_sql`), so the drains copy what they consume
///   and the live keys read through the legs;
/// - `over_journal`, `owed_rebuild`, `owed_collection`: more than
///   [`JOURNAL_SCAN`] visible rows or [`GATE_BUDGET`] distinct entries over
///   the item journal and the legs journal, or a `rebuild` or `collection`
///   entry among them (a
///   collection's change owes globally: its keys are read only by the
///   refresh, which maps it whole);
/// - `over_keys`: the entries map ([`gate_mapping_sql`], at the snapshot's
///   cutoff) to more than [`DIRTY_KEYS`] keys;
/// - `over_rows`: those keys' open legs rows the partial index holds, plus
///   the journaled trades, are more than [`DIRTY_ROWS`];
/// - `clock`: the read's clock is before the cutoff.
///
/// The arrays are read only when every clause holds: a read sent live pays
/// no mapping past the clause that sent it.
fn gate_sql() -> String {
    gate_sql_over(GATE_JOURNALS)
}

/// Both journals' visible rows, in the gate's columns: the item journal's,
/// and the legs journal's with no item.
const GATE_JOURNALS: &str = "SELECT d.kind, d.network, d.trade_id, d.asset_id, d.contract_address, d.token_id, d.item_id \
     FROM shop.item_offer_dirty d \
     UNION ALL \
     SELECT d.kind, d.network, d.trade_id, d.asset_id, d.contract_address, d.token_id, NULL::numeric \
     FROM shop.trade_listing_dirty d";

/// [`gate_sql`] over `journal`, a relation of the journals' columns (`kind`,
/// `network`, `trade_id`, `asset_id`, `contract_address`, `token_id`,
/// `item_id`).
fn gate_sql_over(journal: &str) -> String {
    let (eth, matic) = served_chains();
    let accepted = super::catalog::OFFER_ITEM_LEGS;
    format!(
        "WITH {legs}, \
         item_offer_at AS MATERIALIZED (SELECT s.cutoff FROM shop.item_offer_state s), \
         item_offer_journal AS MATERIALIZED (SELECT e.* FROM ({journal}) e LIMIT {scan}), \
         item_offer_entries AS MATERIALIZED ( \
           SELECT DISTINCT j.kind, CASE WHEN j.kind IN ('trade', 'asset') THEN NULL ELSE j.network END AS network, \
                  j.trade_id, j.asset_id, j.contract_address, j.token_id, j.item_id \
           FROM item_offer_journal j \
           LIMIT {entries}), \
         item_offer_named AS MATERIALIZED ({named}), \
         item_offer_keys AS MATERIALIZED ( \
           SELECT DISTINCT k.network_key, k.contract_address, k.item_id::text AS item_id FROM ({mapping}) k \
           WHERE k.item_id IS NOT NULL AND k.contract_address IS NOT NULL AND k.network_key IN ('ethereum', 'matic') \
           LIMIT {keys}) \
         SELECT g.fallback, \
           CASE WHEN g.fallback IS NULL THEN ARRAY(SELECT k.network_key FROM item_offer_keys k {order}) END AS networks, \
           CASE WHEN g.fallback IS NULL THEN ARRAY(SELECT k.contract_address FROM item_offer_keys k {order}) END AS contracts, \
           CASE WHEN g.fallback IS NULL THEN ARRAY(SELECT k.item_id FROM item_offer_keys k {order}) END AS items \
         FROM (SELECT CASE \
           WHEN s.version IS DISTINCT FROM {VERSION} OR s.decision_sha256 IS DISTINCT FROM '{sha}' \
                OR s.ethereum_chain_id IS DISTINCT FROM {eth} OR s.matic_chain_id IS DISTINCT FROM {matic} THEN 'state' \
           WHEN EXISTS (SELECT 1 FROM shop.chain_cursor t WHERE t.indexer = 'trade_events' \
                        AND t.network IN ('ethereum', 'matic') AND NOT {caught_up}) THEN 'trade_events' \
           WHEN EXISTS (SELECT 1 FROM trade_listing_gate WHERE NOT use_table) THEN 'legs_state' \
           WHEN (SELECT count(*) FROM item_offer_journal) > {JOURNAL_SCAN} \
                OR (SELECT count(*) FROM item_offer_entries) > {GATE_BUDGET} THEN 'over_journal' \
           WHEN EXISTS (SELECT 1 FROM item_offer_entries WHERE kind = 'rebuild') THEN 'owed_rebuild' \
           WHEN EXISTS (SELECT 1 FROM item_offer_entries WHERE kind = 'collection') THEN 'owed_collection' \
           WHEN (SELECT count(*) FROM item_offer_keys) > {DIRTY_KEYS} THEN 'over_keys' \
           WHEN (SELECT count(*) FROM (SELECT 1 FROM shop.trade_listing_legs l \
                   WHERE (lower(l.network), l.contract_address_sent, l.item_id) IN ( \
                           SELECT k.network_key, k.contract_address, k.item_id::numeric FROM item_offer_keys k) \
                     AND l.expires_at > $1 AND {accepted} LIMIT {rows}) r) \
                + (SELECT count(*) FROM (SELECT 1 FROM trade_listing_dirty_ids LIMIT {rows}) j) > {DIRTY_ROWS} \
                THEN 'over_rows' \
           WHEN $1 < s.cutoff THEN 'clock' \
         END AS fallback \
         FROM (SELECT 1) one LEFT JOIN shop.item_offer_state s ON true OFFSET 0) g",
        legs = super::trade_listing::gate_ctes_sql(),
        scan = JOURNAL_SCAN + 1,
        entries = GATE_BUDGET + 1,
        named = gate_named_sql("item_offer_entries"),
        mapping = gate_mapping_sql(
            "item_offer_entries",
            "item_offer_named",
            "(SELECT a.cutoff FROM item_offer_at a)"
        ),
        keys = DIRTY_KEYS + 1,
        rows = DIRTY_ROWS + 1,
        sha = decision_sha256(),
        caught_up = super::trade_events::caught_up_sql("t"),
        order = "ORDER BY k.network_key, k.contract_address, k.item_id",
    )
}

/// [`gate_sql`], for the tests' plans and mutations.
#[cfg(test)]
pub(crate) fn gate_sql_for_tests() -> String {
    gate_sql()
}

/// [`gate`] over `journal` in place of the journals ([`gate_sql_over`]).
#[cfg(test)]
pub(crate) async fn gate_over_for_tests(
    conn: &mut PgConnection,
    journal: &str,
    now: NaiveDateTime,
) -> sqlx::Result<Gate> {
    gate_under_savepoint(conn, gate_sql_over(journal), now).await
}

/// The gate of a grouped read on `conn`'s snapshot at the clock `now`
/// ([`gate_sql`]), the read statement `item_offer.gate`. Not counted: the
/// caller counts the read's path.
///
/// `conn` must be in the read's transaction: the gate runs under a
/// savepoint. A gate that fails other than by a cancel (an SQL error, or an
/// answer it can't use) rolls back to the savepoint and sends the read live
/// ([`LiveReason::GateError`]) on the same snapshot: a gate failure costs
/// the read its offers, not its answer. A cancel (SQLSTATE 57014, the
/// request's statement bound: `crate::db::read_scope`) is returned, so the
/// read answers the bound's 503 rather than run today's statement past the
/// bound. So is a failed rollback, which leaves no snapshot to read on: the
/// rollback's own error when it was cancelled (the bound's 503), else the
/// gate's ([`unrestored`]).
pub(crate) async fn gate(conn: &mut PgConnection, now: NaiveDateTime) -> sqlx::Result<Gate> {
    gate_under_savepoint(conn, gate_sql(), now).await
}

/// [`gate`] of `sql`. The savepoint stays when the gate answers: the read's
/// transaction ends with the read, and a read-only savepoint holds nothing.
async fn gate_under_savepoint(
    conn: &mut PgConnection,
    sql: String,
    now: NaiveDateTime,
) -> sqlx::Result<Gate> {
    sqlx::query("SAVEPOINT item_offer_gate")
        .execute(&mut *conn)
        .await?;
    let gated = run_gate(&mut *conn, sql, now);
    let error = match crate::db::read_scope::named("item_offer.gate", gated).await {
        Ok(gate) => return Ok(gate),
        Err(error) if crate::db::read_scope::is_cancelled(&error) => return Err(error),
        Err(error) => error,
    };
    if let Err(rollback) = sqlx::query("ROLLBACK TO SAVEPOINT item_offer_gate")
        .execute(&mut *conn)
        .await
    {
        tracing::warn!(%error, %rollback, "the item offers' gate failed and its savepoint could not be restored");
        return Err(unrestored(error, rollback));
    }
    tracing::warn!(%error, "the item offers' gate failed: the read takes today's statement");
    Ok(Gate::Live(LiveReason::GateError))
}

/// The error a failed gate answers with when its savepoint could not be
/// restored: the rollback's when Postgres cancelled it (the request's bound
/// ran out on it), so the read answers the bound's 503 as any cancelled read
/// statement does; else the gate's own.
fn unrestored(gate: sqlx::Error, rollback: sqlx::Error) -> sqlx::Error {
    if crate::db::read_scope::is_cancelled(&rollback) {
        rollback
    } else {
        gate
    }
}

/// [`unrestored`], for the tests.
#[cfg(test)]
pub(crate) fn unrestored_for_tests(gate: sqlx::Error, rollback: sqlx::Error) -> sqlx::Error {
    unrestored(gate, rollback)
}

/// The gate's answer: an unknown clause, or a live key whose item ID is not
/// canonical (which the reader's binding would drop, serving that key's
/// stored offers), is an error, so the read goes live.
async fn run_gate(conn: &mut PgConnection, sql: String, now: NaiveDateTime) -> sqlx::Result<Gate> {
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(now)
        .fetch_one(conn)
        .await?;
    let fallback: Option<String> = row.try_get("fallback")?;
    if let Some(clause) = fallback {
        return LiveReason::of_clause(&clause)
            .map(Gate::Live)
            .ok_or_else(|| {
                sqlx::Error::Decode(
                    format!("the item offers' gate named an unknown clause {clause:?}").into(),
                )
            });
    }
    let networks: Vec<String> = row.try_get("networks")?;
    let contracts: Vec<String> = row.try_get("contracts")?;
    let items: Vec<String> = row.try_get("items")?;
    if let Some(item) = items
        .iter()
        .find(|item| !super::catalog::is_canonical_item_id(item))
    {
        return Err(sqlx::Error::Decode(
            format!("the item offers' gate named a non-canonical item ID {item:?}").into(),
        ));
    }
    let live = networks
        .into_iter()
        .zip(contracts)
        .zip(items)
        .map(|((n, c), i)| (n, c, i))
        .collect();
    Ok(Gate::Serve { live })
}
