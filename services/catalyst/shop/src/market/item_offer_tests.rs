//! The item offers (`item_offer`) against the live read, and the machinery
//! that keeps them: the stored rows, passed through the clauses the reader
//! will apply (written here), are the live branch rows on both networks
//! after each kind of change; every decided column journals its key and no
//! other column does; the legs drains copy what they consume on each
//! network; the refresh is atomic, keeps what commits during it, hands over
//! by version, never moves its cutoff back, republishes a renamed item at a
//! new generation, maps a collection entry whole and replaces a leg stored
//! under another key; the mappings read only the open accepted legs; and a
//! publication pairs its rows by key.

use std::sync::Arc;
use std::time::Duration;

use chrono::NaiveDateTime;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;
use crate::market::chain_walk::ChainNet;
use crate::market::item_offer::{self, AfterStaging, Refreshed};
use crate::market::tests::support::OwnDb;
use crate::market::{catalog, listings, owned_items, trade_events, trade_listing};

const CREATOR: &str = "0x00000000000000000000000000000000000000c1";
const OTHER: &str = "0x00000000000000000000000000000000000000c2";
const HOLDER: &str = "0x00000000000000000000000000000000000000c3";
/// A Polygon collection.
const POLY: &str = "0x00000000000000000000000000000000000000a1";
/// A Polygon collection whose items are not approved.
const UNAPPROVED: &str = "0x00000000000000000000000000000000000000a2";
/// A collection on both networks under one address.
const BOTH: &str = "0x00000000000000000000000000000000000000a3";
/// An Ethereum collection.
const ETH: &str = "0x00000000000000000000000000000000000000e1";
const USD: &str = "5000000000000000000";
const MINUTE: i64 = 60_000;

/// The shop.items columns the offers decide on or store: each journals its
/// key (`items_item_offer_update`'s `WHEN`), and a change that sets it.
const DECIDED_ITEM_COLUMNS: [(&str, &str); 18] = [
    ("name", "name || 'x'"),
    ("image", "image || 'x'"),
    ("rarity", "'rare'"),
    ("item_type", "'smart_wearable_v1'"),
    ("category", "'eyewear'"),
    ("body_shapes", "ARRAY['BaseFemale']"),
    ("emote_loop", "true"),
    ("emote_has_sound", "true"),
    ("emote_has_geometry", "true"),
    ("emote_outcome_type", "'social'"),
    ("creator", "'0x00000000000000000000000000000000000000c2'"),
    ("available", "available - 1"),
    (
        "search_is_collection_approved",
        "NOT search_is_collection_approved",
    ),
    ("search_is_store_minter", "NOT search_is_store_minter"),
    ("price", "price + 1"),
    ("created_at", "created_at + 1"),
    ("chain_id", "80002"),
    ("testnet_verified", "NOT testnet_verified"),
];

/// The key columns: a change journals the old key and the new one.
const KEY_COLUMNS: [&str; 3] = ["network", "contract_address", "item_id"];

/// Every other shop.items column, and a change that sets it: none journals
/// anything, and none changes a live row.
const OTHER_ITEM_COLUMNS: [(&str, &str); 20] = [
    ("urn", "urn || '-x'"),
    (
        "beneficiary",
        "'0x00000000000000000000000000000000000000ee'",
    ),
    ("total_supply", "total_supply + 1"),
    ("max_supply", "max_supply + 1"),
    ("description", "'changed'"),
    ("is_smart", "NOT is_smart"),
    ("updated_at", "updated_at + 1"),
    ("reviewed_at", "reviewed_at + 1"),
    ("sold_at", "sold_at + 1"),
    ("first_listed_at", "COALESCE(first_listed_at, 0) + 1"),
    ("min_price", "COALESCE(min_price, 0) + 1"),
    ("max_listing_price", "COALESCE(max_listing_price, 0) + 1"),
    ("min_listing_price", "COALESCE(min_listing_price, 0) + 1"),
    ("listings", "COALESCE(listings, 0) + 1"),
    ("owners", "COALESCE(owners, 0) + 1"),
    ("mirrored_at", "mirrored_at + interval '1 second'"),
    ("search_text", "'changed'"),
    (
        "minters",
        "ARRAY['0x00000000000000000000000000000000000000ee']",
    ),
    ("minter_allowances", "ARRAY[1]::numeric[]"),
    ("content_hash", "'changed'"),
];

/// The shop.collections columns the item orders' checks read, beside the
/// key: each journals its collection.
const CHECKED_COLLECTION_COLUMNS: [(&str, &str); 3] = [
    (
        "minters",
        "minters || ARRAY['0x00000000000000000000000000000000000000ee']",
    ),
    ("chain_id", "80002"),
    ("testnet_verified", "NOT testnet_verified"),
];

/// Every other shop.collections column: none journals anything.
const OTHER_COLLECTION_COLUMNS: [(&str, &str); 17] = [
    ("name", "name || 'x'"),
    ("symbol", "'SYM'"),
    ("creator", "'0x00000000000000000000000000000000000000c2'"),
    ("owner", "'0x00000000000000000000000000000000000000c2'"),
    ("urn", "urn || '-x'"),
    ("is_completed", "NOT is_completed"),
    ("is_approved", "NOT is_approved"),
    ("is_editable", "NOT is_editable"),
    ("items_count", "items_count + 1"),
    (
        "managers",
        "ARRAY['0x00000000000000000000000000000000000000ee']",
    ),
    ("search_is_store_minter", "NOT search_is_store_minter"),
    ("search_text", "'changed'"),
    ("created_at", "created_at + 1"),
    ("updated_at", "updated_at + 1"),
    ("reviewed_at", "reviewed_at + 1"),
    ("first_listed_at", "COALESCE(first_listed_at, 0) + 1"),
    ("mirrored_at", "mirrored_at + interval '1 second'"),
];

fn clock(ms: i64) -> NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap()
        .naive_utc()
}

fn rate() -> ManaUsdRate {
    ManaUsdRate::parse_usd_per_mana("0.5").unwrap()
}

fn chain_of(network: &str) -> i64 {
    match network {
        "ethereum" => 1,
        _ => 137,
    }
}

/// What a trade sends or receives: asset type, contract, value.
struct Asset<'a> {
    asset_type: i16,
    contract: &'a str,
    value: String,
}

/// A seeded trade's ids.
#[derive(Clone)]
struct Trade {
    id: Uuid,
    sent: Uuid,
    hashed: String,
}

/// A database with both networks' trade-events and NFT indexes published
/// at `now`.
struct Fx {
    own: OwnDb,
    pool: PgPool,
    now: i64,
}

impl Fx {
    async fn new(tag: &str) -> Option<Self> {
        let own = OwnDb::create(tag).await?;
        let pool = own.pool.clone();
        let now = chrono::Utc::now().timestamp_millis();
        trade_events::tests::publish_cursors_at(&pool, Some(clock(now))).await;
        owned_items::test_support::publish(&pool, &ChainNet::ALL, false, Duration::ZERO).await;
        Some(Self { own, pool, now })
    }

    async fn sql(&self, sql: &str) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// Item `item` of `contract` on `network` by `creator`: approved, ten in
    /// supply, unpriced. Its collection, on first use, lets the v3
    /// marketplace of the network's chain mint, approved on `approved`.
    async fn item(&self, network: &str, contract: &str, item: i64, creator: &str, approved: bool) {
        let chain = chain_of(network);
        sqlx::query(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, image, name, category, body_shapes, \
                 search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ($1, $2, $3::text::numeric, $4, 'wearable_v2', $5, $6, 'common', 0, 10, 10, 0, 'img', $7, 'hat', \
                 ARRAY['BaseMale'], $8, $9, 0, 0, timezone('UTC', now()))",
        )
        .bind(network)
        .bind(contract)
        .bind(item.to_string())
        .bind(i32::try_from(chain).unwrap())
        .bind(format!("urn:test:{network}:{contract}:{item}"))
        .bind(creator)
        .bind(format!("Item {item}"))
        .bind(approved)
        .bind(1_600_000_000 + item)
        .execute(&self.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
                 is_approved, is_editable, minters, created_at, updated_at, reviewed_at, mirrored_at) \
             VALUES ($1, $2, $3, 'Fixture', $4, $4, $5, true, $6, false, ARRAY[$7], 0, 0, 0, timezone('UTC', now())) \
             ON CONFLICT (network, contract_address) DO NOTHING",
        )
        .bind(network)
        .bind(contract)
        .bind(i32::try_from(chain).unwrap())
        .bind(creator)
        .bind(format!("urn:test:{network}:{contract}"))
        .bind(approved)
        .bind(listings::offchain_marketplace_v3(chain).unwrap().address)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Makes `contract`'s Polygon item `item` a CollectionStore offer at
    /// `price` wei.
    async fn in_store(&self, contract: &str, item: i64, price: &str) {
        self.sql(&format!(
            "UPDATE shop.items SET search_is_store_minter = true, price = {price} \
             WHERE network = 'matic' AND contract_address = '{contract}' AND item_id = {item}"
        ))
        .await;
    }

    /// The token ID of `item`'s `issued`th mint.
    async fn token(&self, item: i64, issued: i64) -> String {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT ($1::numeric * {}::numeric + $2::numeric)::text",
            catalog::ITEM_ID_SHIFT
        )))
        .bind(item.to_string())
        .bind(issued.to_string())
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// `owner` holds `contract`'s `token` on `network`, folded at block 1.
    async fn own_nft(&self, network: &str, contract: &str, token: &str, owner: &str) {
        sqlx::query(
            "INSERT INTO shop.nft (network, contract_address, token_id, owner, minted_block, minted_at, \
                 transferred_block, transferred_log, transferred_at) \
             VALUES ($1, $2, $3::text::numeric, $4, 1, 1, 1, 0, 1) \
             ON CONFLICT (network, contract_address, token_id) DO UPDATE SET owner = EXCLUDED.owner",
        )
        .bind(network)
        .bind(contract)
        .bind(token)
        .bind(owner)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// An open trade on `network` through its v3 marketplace, created an
    /// hour before the clock, expiring and effective `expires_ms` and
    /// `effective_ms` after it; its verdict open.
    #[allow(clippy::too_many_arguments, reason = "one argument per trade field")]
    async fn trade(
        &self,
        network: &str,
        kind: &str,
        signer: &str,
        sent: Asset<'_>,
        received: Asset<'_>,
        expires_ms: i64,
        effective_ms: i64,
    ) -> Trade {
        let chain = chain_of(network);
        let id = Uuid::new_v4();
        let signature = format!("0x{}", Uuid::new_v4().simple());
        let hashed = listings::hashed_signature(&signature);
        sqlx::query(
            "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, \
                 effective_since, contract, created_at) \
             VALUES ($1, upper($2), $3, $4, $5, '{\"uses\": 1}'::jsonb, $6, $7::shop.trade_type, $8, $9, $10, $11)",
        )
        .bind(id)
        .bind(network)
        .bind(chain)
        .bind(&signature)
        .bind(&hashed)
        .bind(signer)
        .bind(kind)
        .bind(clock(self.now + expires_ms))
        .bind(clock(self.now + effective_ms))
        .bind(listings::offchain_marketplace_v3(chain).unwrap().address)
        .bind(clock(self.now - 60 * MINUTE))
        .execute(&self.pool)
        .await
        .unwrap();
        let mut sent_id = Uuid::nil();
        for (direction, a) in [("sent", sent), ("received", received)] {
            let asset_id = Uuid::new_v4();
            if direction == "sent" {
                sent_id = asset_id;
            }
            sqlx::query(
                "INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) \
                 VALUES ($1, $2, $3::shop.asset_direction_type, $4, $5, $6, '')",
            )
            .bind(asset_id)
            .bind(id)
            .bind(direction)
            .bind(a.asset_type)
            .bind(a.contract)
            .bind(signer)
            .execute(&self.pool)
            .await
            .unwrap();
            let (table, column, cast) = match a.asset_type {
                3 => ("trade_assets_erc721", "token_id", ""),
                4 => ("trade_assets_item", "item_id", ""),
                _ => ("trade_assets_erc20", "amount", "::numeric"),
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO shop.{table} (asset_id, {column}) VALUES ($1, $2{cast})"
            )))
            .bind(asset_id)
            .bind(&a.value)
            .execute(&self.pool)
            .await
            .unwrap();
        }
        crate::test_db::open_trade_verdict(&self.pool, &id.to_string()).await;
        Trade {
            id,
            sent: sent_id,
            hashed,
        }
    }

    /// `signer`'s item order of `contract`'s `item` on `network`, received
    /// in `received_type` (2: USD-pegged MANA, 1: MANA), open from a day
    /// ago for thirty days.
    async fn item_order(
        &self,
        network: &str,
        contract: &str,
        item: i64,
        signer: &str,
        received_type: i16,
        amount: &str,
    ) -> Trade {
        self.item_order_at(
            network,
            contract,
            item,
            signer,
            received_type,
            amount,
            30 * 24 * 60 * MINUTE,
            -24 * 60 * MINUTE,
        )
        .await
    }

    /// [`Self::item_order`] expiring and effective at the given offsets.
    #[allow(clippy::too_many_arguments, reason = "one argument per trade field")]
    async fn item_order_at(
        &self,
        network: &str,
        contract: &str,
        item: i64,
        signer: &str,
        received_type: i16,
        amount: &str,
        expires_ms: i64,
        effective_ms: i64,
    ) -> Trade {
        let mana = listings::mana_token(chain_of(network)).unwrap();
        self.trade(
            network,
            "public_item_order",
            signer,
            Asset {
                asset_type: 4,
                contract,
                value: item.to_string(),
            },
            Asset {
                asset_type: received_type,
                contract: mana,
                value: amount.to_string(),
            },
            expires_ms,
            effective_ms,
        )
        .await
    }

    /// `signer`'s NFT order of `contract`'s `token` on `network`, received
    /// in `received_type`, open from a day ago for thirty days.
    async fn nft_order(
        &self,
        network: &str,
        contract: &str,
        token: &str,
        signer: &str,
        received_type: i16,
        amount: &str,
    ) -> Trade {
        let mana = listings::mana_token(chain_of(network)).unwrap();
        self.trade(
            network,
            "public_nft_order",
            signer,
            Asset {
                asset_type: 3,
                contract,
                value: token.to_string(),
            },
            Asset {
                asset_type: received_type,
                contract: mana,
                value: amount.to_string(),
            },
            30 * 24 * 60 * MINUTE,
            -24 * 60 * MINUTE,
        )
        .await
    }

    /// `n` open MANA resales of `contract`'s item 100 on Polygon, in one
    /// statement per table.
    async fn resales(&self, contract: &str, n: i64) {
        self.resales_on("matic", contract, n).await;
    }

    /// [`Self::resales`] on `network`, its trades naming it in upper case.
    async fn resales_on(&self, network: &str, contract: &str, n: i64) {
        let chain = chain_of(network);
        let market = listings::offchain_marketplace_v3(chain).unwrap().address;
        let mana = listings::mana_token(chain).unwrap();
        let stored = network.to_uppercase();
        let seed = format!("{network}-{contract}");
        let (expires, effective, created) = (
            clock(self.now + 30 * 24 * 60 * MINUTE),
            clock(self.now - 24 * 60 * MINUTE),
            clock(self.now - 60 * MINUTE),
        );
        self.sql(&format!(
            "INSERT INTO shop.trades (id, network, chain_id, signature, hashed_signature, checks, signer, type, expires_at, \
                 effective_since, contract, created_at) \
             SELECT md5('{seed}-resale-' || g)::uuid, '{stored}', {chain}, '{seed}-sig-' || g, '{seed}-hash-' || g, \
                    '{{\"uses\": 1}}'::jsonb, '{HOLDER}', 'public_nft_order', '{expires}', '{effective}', '{market}', '{created}' \
             FROM generate_series(1, {n}) g; \
             INSERT INTO shop.trade_assets (id, trade_id, direction, asset_type, contract_address, beneficiary, extra) \
             SELECT md5('{seed}-sent-' || g)::uuid, md5('{seed}-resale-' || g)::uuid, 'sent'::shop.asset_direction_type, 3, '{contract}', '{HOLDER}', '' \
             FROM generate_series(1, {n}) g \
             UNION ALL \
             SELECT md5('{seed}-recv-' || g)::uuid, md5('{seed}-resale-' || g)::uuid, 'received'::shop.asset_direction_type, 1, '{mana}', '{HOLDER}', '' \
             FROM generate_series(1, {n}) g; \
             INSERT INTO shop.trade_assets_erc721 (asset_id, token_id) \
             SELECT md5('{seed}-sent-' || g)::uuid, (100 * {shift}::numeric + g)::text FROM generate_series(1, {n}) g; \
             INSERT INTO shop.trade_assets_erc20 (asset_id, amount) \
             SELECT md5('{seed}-recv-' || g)::uuid, 1000000000000000000 FROM generate_series(1, {n}) g; \
             INSERT INTO shop.trade_chain_state (trade_id, network, status, folded_block, digest) \
             SELECT md5('{seed}-resale-' || g)::uuid, '{network}', 'open', 0, '{seed}-hash-' || g FROM generate_series(1, {n}) g",
            shift = catalog::ITEM_ID_SHIFT,
        ))
        .await;
    }

    /// Both networks' legs drains, then a refresh at the clock's cutoff.
    async fn settle(&self) -> Refreshed {
        for net in ChainNet::ALL {
            trade_listing::drain(&self.pool, net).await.unwrap();
        }
        self.refresh().await
    }

    async fn refresh(&self) -> Refreshed {
        self.refresh_at(self.now - 10 * MINUTE).await
    }

    async fn refresh_at(&self, cutoff: i64) -> Refreshed {
        item_offer::refresh_at(&self.pool, clock(cutoff), AfterStaging::Publish)
            .await
            .unwrap()
    }

    /// The live branch rows at `at`, one text per row, on a repeatable-read
    /// snapshot: the oracle.
    async fn live(&self, conn: &mut sqlx::PgConnection, at: i64) -> Vec<String> {
        let f = parse_unified_filters(&[]);
        let b = super::queries::unified_rows_live_sql(&f, rate(), clock(at));
        sqlx::query_scalar_with(
            sqlx::AssertSqlSafe(format!(
                "SELECT concat_ws('|', r.source, r.acquisition, r.trade_id, r.trade_type, r.signer, r.contract_address, \
                        r.item_id, COALESCE(r.token_id, '-'), r.name, r.image, r.rarity, r.item_type, r.wearable_category, \
                        COALESCE(r.emote_loop::text, '-'), r.creator, COALESCE(r.seller, '-'), COALESCE(r.issued_id, '-'), \
                        r.usd_wei::text, COALESCE(r.available, '-'), r.network, r.created_at::text, COALESCE(r.gender, '-')) \
                 FROM ({}) r ORDER BY 1",
                b.sql
            )),
            b.args,
        )
        .fetch_all(conn)
        .await
        .unwrap()
    }

    /// The stored offers through the clauses the reader applies at `at`:
    /// clock, the verdict published by its network's ready trade-events
    /// cursor, an NFT offer's backing over its stored copy
    /// (`nft_leg_backed_sql`), the request's approval filter; then the
    /// branch's projection, in [`Self::live`]'s spelling.
    async fn stored(&self, conn: &mut sqlx::PgConnection, at: i64) -> Vec<String> {
        let (eth, matic) = catalog::served_chains();
        let sql = format!(
            "WITH {gate}, {tail}, item_offer_cursor AS MATERIALIZED ( \
               SELECT c.network, c.chain_id, c.folded_block FROM shop.chain_cursor c \
               WHERE c.indexer = 'trade_events' AND {ready}) \
             SELECT concat_ws('|', t.source, t.acquisition, \
                    CASE WHEN t.acquisition = 'store' THEN t.contract_address || '-' || t.item_id::text ELSE t.trade_id::text END, \
                    COALESCE(t.type, 'public_item_order'), COALESCE(t.signer, t.creator), t.contract_address, t.item_id::text, \
                    COALESCE(t.token_id, '-'), t.name, t.image, t.rarity, t.item_type, t.category, \
                    COALESCE(t.emote_loop::text, '-'), t.creator, \
                    CASE WHEN t.type = 'public_nft_order' THEN t.signer ELSE '-' END, \
                    CASE WHEN t.token_id IS NOT NULL THEN mod(t.token_id::numeric, {shift}::numeric)::text ELSE '-' END, \
                    (CASE WHEN t.acquisition = 'store' THEN t.price::numeric * $2::numeric \
                          WHEN t.source = 'legacy' THEN t.amount_received::numeric * $2::numeric \
                          ELSE t.amount_received::numeric END)::text, \
                    COALESCE((CASE WHEN t.acquisition = 'store' OR t.type = 'public_item_order' THEN t.available END)::text, '-'), \
                    upper(t.network_key), \
                    ((EXTRACT(EPOCH FROM CASE WHEN t.acquisition = 'store' THEN to_timestamp(t.item_created_at) AT TIME ZONE 'UTC' \
                                              ELSE t.created_at END) * 1000)::bigint)::text, \
                    COALESCE(CASE WHEN t.item_type = 'emote_v1' THEN NULL \
                                  WHEN t.body_shapes @> ARRAY['BaseMale','BaseFemale']::text[] THEN 'unisex' \
                                  WHEN t.body_shapes @> ARRAY['BaseMale']::text[] THEN 'male' \
                                  WHEN t.body_shapes @> ARRAY['BaseFemale']::text[] THEN 'female' END, '-')) \
             FROM (SELECT o.*, false AS land_branch FROM shop.item_offer o) t \
             WHERE t.approved AND (t.acquisition = 'store' OR ( \
                   t.expires_at > $1 AND t.effective_since <= $1 \
                   AND EXISTS (SELECT 1 FROM item_offer_cursor c WHERE c.network = t.network_key AND c.chain_id = t.chain_id \
                               AND t.verdict_block BETWEEN 0 AND c.folded_block) \
                   AND (t.token_num IS NULL OR {backed}))) \
             ORDER BY 1",
            gate = trade_listing::gate_ctes_sql(),
            tail = catalog::listing_nft_tail_ctes_sql(),
            ready = trade_events::verdicts_ready_sql("c", "$1"),
            shift = catalog::ITEM_ID_SHIFT,
            backed = catalog::nft_leg_backed_sql("$1", eth, matic, true),
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(clock(at))
            .bind(super::super::items::rate_to_numeric_string(rate()))
            .fetch_all(conn)
            .await
            .unwrap()
    }

    async fn snapshot(&self) -> sqlx::Transaction<'static, sqlx::Postgres> {
        let mut tx = self.pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx
    }

    /// The stored offers served at the clock and a minute later equal the
    /// live rows, each on one snapshot. Answers the rows at the clock.
    async fn compare(&self, label: &str) -> Vec<String> {
        let mut first = Vec::new();
        for at in [self.now, self.now + MINUTE] {
            let mut tx = self.snapshot().await;
            let want = self.live(&mut tx, at).await;
            let got = self.stored(&mut tx, at).await;
            assert_eq!(got, want, "{label} at +{} ms", at - self.now);
            if at == self.now {
                first = want;
            }
        }
        first
    }

    /// The journal, as (kind, network, contract, item or token) text.
    async fn journal(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT concat_ws('|', kind, COALESCE(network, '-'), COALESCE(contract_address, '-'), \
                    COALESCE(item_id::text, token_id::text, '-'), COALESCE(trade_id::text, asset_id::text, '-')) \
             FROM shop.item_offer_dirty ORDER BY 1",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn clear_journal(&self) {
        self.sql("DELETE FROM shop.item_offer_dirty").await;
    }

    /// Each stored row's generation, by (acquisition, key, trade).
    async fn generations(&self) -> Vec<(String, i64)> {
        sqlx::query_as(
            "SELECT concat_ws('|', acquisition, network_key, contract_address, item_id::text, COALESCE(trade_id::text, '-'), \
                    COALESCE(received_asset_id::text, '-')), generation FROM shop.item_offer ORDER BY 1",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn state_generation(&self) -> i64 {
        sqlx::query_scalar("SELECT generation FROM shop.item_offer_state")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn count(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn drop(self) {
        self.own.drop().await;
    }
}

fn key(network: &str, contract: &str, item: i64) -> String {
    format!("item|{network}|{contract}|{item}|-")
}

/// The stored offers, through the reader's clauses, are the live rows on
/// both networks: item orders in USD and in MANA, USD NFT orders backed and
/// not, MANA resales (stored nowhere, read nowhere by default), store rows,
/// sold-out items, foreign signers, unapproved items, trades expiring or
/// taking effect between the cutoff and the read, and one address on both
/// networks; then after a rename, a sale of the last unit, a sold verdict,
/// a cancellation, a token changing hands, a new listing, a collection's
/// minters and an item deleted.
#[tokio::test]
async fn the_offers_are_the_live_rows_on_both_networks() {
    let Some(fx) = Fx::new("itemofferoracle").await else {
        return;
    };
    for i in 0..8 {
        fx.item("matic", POLY, i, CREATOR, true).await;
    }
    fx.item("matic", UNAPPROVED, 0, CREATOR, false).await;
    fx.item("matic", BOTH, 0, CREATOR, true).await;
    fx.item("ethereum", BOTH, 0, CREATOR, true).await;
    fx.item("ethereum", ETH, 0, CREATOR, true).await;
    fx.item("ethereum", ETH, 1, CREATOR, true).await;
    // Item orders: two in USD on one item, one in MANA, one sold out, one by
    // a stranger, one expired between the cutoff and the clock, one
    // expiring and one taking effect within the next minute.
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, "3000000000000000000")
        .await;
    let mana = fx
        .item_order("matic", POLY, 1, CREATOR, 1, "8000000000000000000")
        .await;
    fx.sql("UPDATE shop.items SET available = 0 WHERE network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a1' AND item_id = 5").await;
    fx.item_order("matic", POLY, 5, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 6, OTHER, 2, USD).await;
    fx.item_order_at(
        "matic",
        POLY,
        0,
        CREATOR,
        2,
        "4000000000000000000",
        -5 * MINUTE,
        -24 * 60 * MINUTE,
    )
    .await;
    fx.item_order_at(
        "matic",
        POLY,
        1,
        CREATOR,
        2,
        "4000000000000000000",
        30_000,
        -24 * 60 * MINUTE,
    )
    .await;
    fx.item_order_at(
        "matic",
        POLY,
        7,
        CREATOR,
        2,
        "4000000000000000000",
        30 * 24 * 60 * MINUTE,
        30_000,
    )
    .await;
    fx.item_order("matic", UNAPPROVED, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", BOTH, 0, CREATOR, 2, USD).await;
    fx.item_order("ethereum", BOTH, 0, CREATOR, 2, "7000000000000000000")
        .await;
    fx.item_order("ethereum", ETH, 0, CREATOR, 2, USD).await;
    // NFT orders: in USD backed and not, on both networks; a MANA resale.
    let held = fx.token(3, 1).await;
    fx.own_nft("matic", POLY, &held, HOLDER).await;
    fx.nft_order("matic", POLY, &held, HOLDER, 2, "2000000000000000000")
        .await;
    let unbacked = fx.token(3, 2).await;
    fx.own_nft("matic", POLY, &unbacked, OTHER).await;
    fx.nft_order("matic", POLY, &unbacked, HOLDER, 2, "2000000000000000000")
        .await;
    let resold = fx.token(4, 1).await;
    fx.own_nft("matic", POLY, &resold, HOLDER).await;
    fx.nft_order("matic", POLY, &resold, HOLDER, 1, "2000000000000000000")
        .await;
    let eth_token = fx.token(1, 1).await;
    fx.own_nft("ethereum", ETH, &eth_token, HOLDER).await;
    let eth_nft = fx
        .nft_order(
            "ethereum",
            ETH,
            &eth_token,
            HOLDER,
            2,
            "9000000000000000000",
        )
        .await;
    // Store rows.
    fx.in_store(POLY, 2, "1000000000000000000").await;
    fx.in_store(POLY, 0, "6000000000000000000").await;

    assert!(matches!(
        fx.settle().await,
        Refreshed::Built {
            reason: "state",
            ..
        }
    ));
    let rows = fx.compare("built").await;
    let stored = fx.count("SELECT count(*) FROM shop.item_offer").await;
    // Served at the clock: POLY/0 twice and its store row, POLY/1 in MANA
    // and in USD, POLY/2's store row, BOTH on each network, ETH/0, the two
    // backed NFT orders.
    assert_eq!(rows.len(), 11, "{rows:#?}");
    assert!(
        rows.iter().any(|r| r.contains("|ETHEREUM|")) && rows.iter().any(|r| r.contains("|MATIC|")),
        "both networks: {rows:#?}"
    );
    // Stored beyond them: the expired one, the one not yet effective, the
    // unapproved item's, the unbacked NFT order.
    assert_eq!(stored, 15);

    fx.sql("UPDATE shop.items SET name = 'Renamed' WHERE network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a1' AND item_id = 0").await;
    assert!(matches!(fx.settle().await, Refreshed::Keyed { keys: 1 }));
    fx.compare("renamed").await;

    fx.sql("UPDATE shop.items SET available = 0 WHERE network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a1' AND item_id = 1").await;
    fx.settle().await;
    fx.compare("sold out").await;

    fx.sql(&format!(
        "UPDATE shop.trade_chain_state SET status = 'sold', folded_block = 5 WHERE trade_id = '{}'",
        eth_nft.id
    ))
    .await;
    fx.settle().await;
    fx.compare("sold verdict").await;

    fx.sql(&format!(
        "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) \
         VALUES ('{}', 'signer', '{CREATOR}', 'sig')",
        mana.hashed
    ))
    .await;
    assert!(matches!(
        fx.settle().await,
        Refreshed::Built {
            reason: "rebuild",
            ..
        }
    ));
    fx.compare("cancelled").await;

    fx.own_nft("matic", POLY, &held, OTHER).await;
    fx.settle().await;
    fx.compare("token changed hands").await;
    fx.own_nft("matic", POLY, &unbacked, HOLDER).await;
    fx.settle().await;
    fx.compare("token came back").await;

    fx.item_order("matic", POLY, 2, CREATOR, 2, USD).await;
    fx.item_order("ethereum", ETH, 1, CREATOR, 1, USD).await;
    fx.settle().await;
    fx.compare("new listings").await;

    fx.sql("UPDATE shop.collections SET minters = '{}' WHERE network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a3'").await;
    fx.settle().await;
    let rows = fx.compare("minters revoked").await;
    assert!(
        !rows
            .iter()
            .any(|r| r.contains(BOTH) && r.contains("|MATIC|")),
        "the revoked collection's item order is gone, its Ethereum twin stays: {rows:#?}"
    );
    assert!(
        rows.iter()
            .any(|r| r.contains(BOTH) && r.contains("|ETHEREUM|"))
    );

    fx.sql("DELETE FROM shop.items WHERE network = 'ethereum' AND contract_address = '0x00000000000000000000000000000000000000e1' AND item_id = 0").await;
    fx.settle().await;
    fx.compare("item deleted").await;

    // A legs drain the refresh has not caught up with: the offers lag, and
    // only the next refresh brings them back.
    fx.item_order("matic", POLY, 7, CREATOR, 1, USD).await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let mut tx = fx.snapshot().await;
    assert_ne!(
        fx.stored(&mut tx, fx.now).await,
        fx.live(&mut tx, fx.now).await
    );
    drop(tx);
    fx.refresh().await;
    fx.compare("caught up").await;
    fx.drop().await;
}

/// Every decided shop.items column journals its key, a key change journals
/// both keys, and every other column journals nothing while the live rows
/// stay byte-identical; the lists cover every column of shop.items.
#[tokio::test]
async fn each_decided_item_column_journals_its_key_and_no_other_does() {
    let Some(fx) = Fx::new("itemofferitemcols").await else {
        return;
    };
    let mut columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_schema = 'shop' AND table_name = 'items'",
    )
    .fetch_all(&fx.pool)
    .await
    .unwrap();
    columns.sort();
    let mut listed: Vec<String> = DECIDED_ITEM_COLUMNS
        .iter()
        .chain(OTHER_ITEM_COLUMNS.iter())
        .map(|(c, _)| (*c).to_string())
        .chain(KEY_COLUMNS.iter().map(|c| (*c).to_string()))
        .collect();
    listed.sort();
    assert_eq!(listed, columns, "classify every shop.items column");

    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item("matic", POLY, 1, CREATOR, true).await;
    fx.in_store(POLY, 0, "1000000000000000000").await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.settle().await;
    fx.clear_journal().await;
    let target = "network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a1' AND item_id = 0";

    let live_json = async || -> Vec<String> {
        let f = parse_unified_filters(&[]);
        let b = super::queries::unified_rows_live_sql(&f, rate(), clock(fx.now));
        sqlx::query_scalar_with(
            sqlx::AssertSqlSafe(format!(
                "SELECT to_jsonb(r)::text FROM ({}) r ORDER BY 1",
                b.sql
            )),
            b.args,
        )
        .fetch_all(&fx.pool)
        .await
        .unwrap()
    };
    let before = live_json().await;
    assert_eq!(
        before.len(),
        2,
        "an item order and a store row: {before:#?}"
    );
    for (column, change) in OTHER_ITEM_COLUMNS {
        fx.sql(&format!(
            "UPDATE shop.items SET {column} = {change} WHERE {target}"
        ))
        .await;
        assert_eq!(fx.journal().await, Vec::<String>::new(), "{column}");
        assert_eq!(live_json().await, before, "{column} changes no live row");
    }
    for (column, change) in DECIDED_ITEM_COLUMNS {
        fx.sql(&format!(
            "UPDATE shop.items SET {column} = {change} WHERE {target}"
        ))
        .await;
        assert_eq!(fx.journal().await, vec![key("matic", POLY, 0)], "{column}");
        fx.clear_journal().await;
    }
    // A key move journals the old key and the new one.
    fx.sql(&format!("UPDATE shop.items SET item_id = 9 WHERE {target}"))
        .await;
    assert_eq!(
        fx.journal().await,
        vec![key("matic", POLY, 0), key("matic", POLY, 9)]
    );
    fx.clear_journal().await;
    fx.sql("UPDATE shop.items SET contract_address = '0x00000000000000000000000000000000000000a2' WHERE item_id = 9")
        .await;
    assert_eq!(
        fx.journal().await,
        vec![key("matic", POLY, 9), key("matic", UNAPPROVED, 9)]
    );
    fx.clear_journal().await;
    fx.sql("UPDATE shop.items SET network = 'ethereum' WHERE item_id = 9")
        .await;
    assert_eq!(
        fx.journal().await,
        vec![key("ethereum", UNAPPROVED, 9), key("matic", UNAPPROVED, 9)]
    );
    fx.clear_journal().await;
    // A statement over two items journals each; a no-op update nothing.
    fx.sql("UPDATE shop.items SET name = 'Both'").await;
    assert_eq!(
        fx.journal().await,
        vec![key("ethereum", UNAPPROVED, 9), key("matic", POLY, 1)]
    );
    fx.clear_journal().await;
    fx.sql("UPDATE shop.items SET name = name").await;
    assert_eq!(fx.journal().await, Vec::<String>::new());
    fx.drop().await;
}

/// The collection columns the item orders' checks read journal their
/// collection (both keys when it moves); no other column journals anything.
#[tokio::test]
async fn each_checked_collection_column_journals_it_and_no_other_does() {
    let Some(fx) = Fx::new("itemoffercollcols").await else {
        return;
    };
    let mut columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name::text FROM information_schema.columns WHERE table_schema = 'shop' AND table_name = 'collections'",
    )
    .fetch_all(&fx.pool)
    .await
    .unwrap();
    columns.sort();
    let mut listed: Vec<String> = CHECKED_COLLECTION_COLUMNS
        .iter()
        .chain(OTHER_COLLECTION_COLUMNS.iter())
        .map(|(c, _)| (*c).to_string())
        .chain(["network", "contract_address"].map(String::from))
        .collect();
    listed.sort();
    assert_eq!(listed, columns, "classify every shop.collections column");

    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.clear_journal().await;
    let target =
        "network = 'matic' AND contract_address = '0x00000000000000000000000000000000000000a1'";
    let entry = |network: &str, contract: &str| format!("collection|{network}|{contract}|-|-");
    for (column, change) in OTHER_COLLECTION_COLUMNS {
        fx.sql(&format!(
            "UPDATE shop.collections SET {column} = {change} WHERE {target}"
        ))
        .await;
        assert_eq!(fx.journal().await, Vec::<String>::new(), "{column}");
    }
    for (column, change) in CHECKED_COLLECTION_COLUMNS {
        fx.sql(&format!(
            "UPDATE shop.collections SET {column} = {change} WHERE {target}"
        ))
        .await;
        assert_eq!(fx.journal().await, vec![entry("matic", POLY)], "{column}");
        fx.clear_journal().await;
    }
    fx.sql(&format!(
        "UPDATE shop.collections SET contract_address = '{UNAPPROVED}' WHERE {target}"
    ))
    .await;
    assert_eq!(
        fx.journal().await,
        vec![entry("matic", POLY), entry("matic", UNAPPROVED)]
    );
    fx.clear_journal().await;
    fx.sql("DELETE FROM shop.collections").await;
    assert_eq!(fx.journal().await, vec![entry("matic", UNAPPROVED)]);
    fx.drop().await;
}

/// Inserting or deleting more than 10,000 items in one statement journals
/// one `rebuild`; fewer journal their keys.
#[tokio::test]
async fn a_statement_past_ten_thousand_items_journals_one_rebuild() {
    let Some(fx) = Fx::new("itemofferbulk").await else {
        return;
    };
    let insert = |from: i64, to: i64| {
        format!(
            "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
                 total_supply, max_supply, available, price, name, category, created_at, updated_at, reviewed_at, mirrored_at) \
             SELECT 'matic', '{POLY}', g, 137, 'wearable_v2', 'urn:bulk:' || g, '{CREATOR}', 'common', 0, 1, 1, 0, 'Bulk', \
                    'hat', 0, 0, 0, timezone('UTC', now()) FROM generate_series({from}, {to}) g"
        )
    };
    fx.sql(&insert(1, 10_001)).await;
    assert_eq!(fx.journal().await, vec!["rebuild|-|-|-|-".to_string()]);
    fx.clear_journal().await;
    fx.sql("DELETE FROM shop.items WHERE item_id <= 10001")
        .await;
    assert_eq!(fx.journal().await, vec!["rebuild|-|-|-|-".to_string()]);
    fx.clear_journal().await;
    fx.sql(&insert(1, 3)).await;
    assert_eq!(
        fx.journal().await,
        vec![
            key("matic", POLY, 1),
            key("matic", POLY, 2),
            key("matic", POLY, 3)
        ]
    );
    fx.clear_journal().await;
    fx.sql(&insert(4, 10_003)).await;
    assert_eq!(
        fx.count("SELECT count(*) FROM shop.item_offer_dirty WHERE kind = 'item'")
            .await,
        10_000,
        "10,000 rows are keys"
    );
    fx.drop().await;
}

/// A verdict written on either network journals its trade with its
/// network; a cancellation journals a `rebuild`.
#[tokio::test]
async fn verdicts_on_either_network_and_cancellations_are_journaled() {
    let Some(fx) = Fx::new("itemofferverdicts").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item("ethereum", ETH, 0, CREATOR, true).await;
    fx.clear_journal().await;
    let polygon = fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    let ethereum = fx.item_order("ethereum", ETH, 0, CREATOR, 2, USD).await;
    let trades = |t: &[(&str, &Trade)]| -> Vec<String> {
        let mut v: Vec<String> = t
            .iter()
            .map(|(n, t)| format!("trade|{n}|-|-|{}", t.id))
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        fx.journal().await,
        trades(&[("matic", &polygon), ("ethereum", &ethereum)]),
        "the inserts' verdicts"
    );
    fx.clear_journal().await;
    fx.sql("UPDATE shop.trade_chain_state SET folded_block = 3")
        .await;
    assert_eq!(
        fx.journal().await,
        trades(&[("matic", &polygon), ("ethereum", &ethereum)])
    );
    fx.clear_journal().await;
    fx.sql(&format!(
        "DELETE FROM shop.trade_chain_state WHERE trade_id = '{}'",
        ethereum.id
    ))
    .await;
    assert_eq!(fx.journal().await, trades(&[("ethereum", &ethereum)]));
    fx.clear_journal().await;
    fx.sql(&format!(
        "INSERT INTO shop.trade_cancellations (target_hashed_signature, kind, signer, signature) \
         VALUES ('{}', 'signer', '{CREATOR}', 'sig')",
        polygon.hashed
    ))
    .await;
    assert_eq!(fx.journal().await, vec!["rebuild|-|-|-|-".to_string()]);
    fx.drop().await;
}

/// Each network's legs drain copies the trades, legs and tokens it
/// consumed, or one `rebuild` when it rebuilt; a network whose legs another
/// version built fails the legs gate until this version's drain rebuilds it.
#[tokio::test]
async fn each_network_drain_copies_what_it_consumes() {
    let Some(fx) = Fx::new("itemoffercopy").await else {
        return;
    };
    fx.item("matic", POLY, 3, CREATOR, true).await;
    fx.item("ethereum", ETH, 3, CREATOR, true).await;
    // First drains build both networks.
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let mut journal = fx.journal().await;
    journal.retain(|e| e.starts_with("rebuild"));
    assert_eq!(
        journal,
        vec![
            "rebuild|ethereum|-|-|-".to_string(),
            "rebuild|matic|-|-|-".to_string()
        ]
    );
    for (network, contract) in [("matic", POLY), ("ethereum", ETH)] {
        let (net, other, other_network) = if network == "matic" {
            (ChainNet::Matic, ChainNet::Ethereum, "ethereum")
        } else {
            (ChainNet::Ethereum, ChainNet::Matic, "matic")
        };
        let token = fx.token(3, 1).await;
        fx.own_nft(network, contract, &token, HOLDER).await;
        let t = fx
            .nft_order(network, contract, &token, HOLDER, 2, USD)
            .await;
        fx.clear_journal().await;
        trade_listing::drain(&fx.pool, net).await.unwrap();
        let journal = fx.journal().await;
        assert!(
            journal.contains(&format!("trade|{network}|-|-|{}", t.id)),
            "{network}: the trade: {journal:#?}"
        );
        // The legs triggers journal a trade's rows on every network (an
        // asset row knows no network): the other network's drain copies
        // them under its own, and the mapping resolves the trade's.
        fx.clear_journal().await;
        trade_listing::drain(&fx.pool, other).await.unwrap();
        let journal = fx.journal().await;
        assert!(
            journal.contains(&format!("trade|{other_network}|-|-|{}", t.id)),
            "{network}: the other network's copy: {journal:#?}"
        );
        // A leg and a token journaled on this network alone: only its own
        // drain copies them.
        fx.sql(&format!(
            "INSERT INTO shop.trade_listing_dirty (network, kind, asset_id) VALUES ('{network}', 'asset', '{}'); \
             INSERT INTO shop.trade_listing_dirty (network, kind, contract_address, token_id) \
             VALUES ('{network}', 'nft', '{contract}', {token})",
            t.sent
        ))
        .await;
        fx.clear_journal().await;
        trade_listing::drain(&fx.pool, other).await.unwrap();
        assert_eq!(fx.journal().await, Vec::<String>::new(), "{network}");
        trade_listing::drain(&fx.pool, net).await.unwrap();
        let journal = fx.journal().await;
        assert!(
            journal.contains(&format!("asset|{network}|-|-|{}", t.sent)),
            "{network}: the leg: {journal:#?}"
        );
        assert!(
            journal.contains(&format!("nft|{network}|{contract}|{token}|-")),
            "{network}: the token: {journal:#?}"
        );
    }
    // Legs another version built fail the gate, until this version's drain
    // rebuilds them and copies the rebuild.
    let gate = async || -> Vec<(String, bool)> {
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH {} SELECT network, use_table FROM trade_listing_gate ORDER BY 1",
            trade_listing::gate_ctes_sql()
        )))
        .fetch_all(&fx.pool)
        .await
        .unwrap()
    };
    assert_eq!(
        gate().await,
        vec![("ethereum".to_string(), true), ("matic".to_string(), true)]
    );
    fx.sql(&format!(
        "UPDATE shop.trade_listing_state SET predicate_version = {}, drained_at = drained_at - interval '1 hour' \
         WHERE network = 'matic'",
        trade_listing::PREDICATE_VERSION - 1
    ))
    .await;
    assert_eq!(
        gate().await,
        vec![("ethereum".to_string(), true), ("matic".to_string(), false)],
        "an older version's legs fail legs_state"
    );
    fx.clear_journal().await;
    trade_listing::drain(&fx.pool, ChainNet::Matic)
        .await
        .unwrap();
    assert_eq!(fx.journal().await, vec!["rebuild|matic|-|-|-".to_string()]);
    assert_eq!(
        gate().await,
        vec![("ethereum".to_string(), true), ("matic".to_string(), true)]
    );
    fx.drop().await;
}

/// A refresh that fails after staging publishes nothing and consumes
/// nothing: the entries, the rows and the state are as before.
#[tokio::test]
async fn a_failed_refresh_consumes_nothing() {
    let Some(fx) = Fx::new("itemofferatomic").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.settle().await;
    let rows = fx.generations().await;
    let state: (i64, NaiveDateTime) =
        sqlx::query_as("SELECT generation, refreshed_at FROM shop.item_offer_state")
            .fetch_one(&fx.pool)
            .await
            .unwrap();
    fx.sql("UPDATE shop.items SET name = 'Renamed'").await;
    let journal = fx.journal().await;
    assert_eq!(journal, vec![key("matic", POLY, 0)]);
    let failed =
        item_offer::refresh_at(&fx.pool, clock(fx.now - 10 * MINUTE), AfterStaging::Fail).await;
    assert!(failed.is_err());
    assert_eq!(fx.journal().await, journal);
    assert_eq!(fx.generations().await, rows);
    let after: (i64, NaiveDateTime) =
        sqlx::query_as("SELECT generation, refreshed_at FROM shop.item_offer_state")
            .fetch_one(&fx.pool)
            .await
            .unwrap();
    assert_eq!(after, state);
    assert!(matches!(fx.refresh().await, Refreshed::Keyed { keys: 1 }));
    fx.compare("after the retry").await;
    fx.drop().await;
}

/// An entry committed while a refresh is between its decision and its
/// publication is not consumed by it, and the next refresh publishes it.
#[tokio::test]
async fn an_entry_committed_mid_refresh_survives_it() {
    let Some(fx) = Fx::new("itemoffermidway").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item("matic", POLY, 1, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 1, CREATOR, 2, USD).await;
    fx.settle().await;
    fx.sql("UPDATE shop.items SET name = 'First' WHERE item_id = 0")
        .await;
    let staged = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    let held = tokio::spawn({
        let pool = fx.pool.clone();
        let cutoff = clock(fx.now - 10 * MINUTE);
        let (staged, resume) = (staged.clone(), resume.clone());
        async move { item_offer::refresh_at(&pool, cutoff, AfterStaging::Wait { staged, resume }).await }
    });
    staged.notified().await;
    // The writer neither waits for the refresh nor loses its entry.
    tokio::time::timeout(
        Duration::from_secs(5),
        fx.sql("UPDATE shop.items SET name = 'Second' WHERE item_id = 1"),
    )
    .await
    .expect("a writer does not wait for the refresh");
    resume.notify_one();
    assert!(matches!(
        held.await.unwrap().unwrap(),
        Refreshed::Keyed { keys: 1 }
    ));
    assert_eq!(fx.journal().await, vec![key("matic", POLY, 1)]);
    let mut tx = fx.snapshot().await;
    assert_ne!(
        fx.stored(&mut tx, fx.now).await,
        fx.live(&mut tx, fx.now).await
    );
    drop(tx);
    assert!(matches!(fx.refresh().await, Refreshed::Keyed { keys: 1 }));
    fx.compare("the second rename").await;
    fx.drop().await;
}

/// While a newer version's refresh or legs drain ran within ten minutes, an
/// older version's refresh stands down, consuming and writing nothing; once
/// they are stale, it rebuilds under its own version.
#[tokio::test]
async fn an_older_version_stands_down() {
    let Some(fx) = Fx::new("itemofferhandover").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.settle().await;
    fx.sql(&format!(
        "UPDATE shop.item_offer_state SET version = {}, refreshed_at = timezone('UTC', now())",
        item_offer::VERSION + 1
    ))
    .await;
    fx.sql("UPDATE shop.items SET name = 'Renamed'").await;
    let journal = fx.journal().await;
    let rows = fx.generations().await;
    assert_eq!(fx.refresh().await, Refreshed::StoodDown);
    assert_eq!(fx.journal().await, journal);
    assert_eq!(fx.generations().await, rows);
    fx.sql("UPDATE shop.item_offer_state SET refreshed_at = refreshed_at - interval '11 minutes'")
        .await;
    assert!(matches!(
        fx.refresh().await,
        Refreshed::Built {
            reason: "state",
            ..
        }
    ));
    let version: i32 = sqlx::query_scalar("SELECT version FROM shop.item_offer_state")
        .fetch_one(&fx.pool)
        .await
        .unwrap();
    assert_eq!(version, item_offer::VERSION);
    fx.compare("taken back").await;
    // A newer legs drain on either network stands this version down too.
    fx.sql(&format!(
        "UPDATE shop.trade_listing_state SET predicate_version = {}, drained_at = timezone('UTC', now()) \
         WHERE network = 'ethereum'",
        trade_listing::PREDICATE_VERSION + 1
    ))
    .await;
    fx.sql("UPDATE shop.items SET name = 'Again'").await;
    assert_eq!(fx.refresh().await, Refreshed::StoodDown);
    assert_eq!(fx.journal().await, vec![key("matic", POLY, 0)]);
    fx.drop().await;
}

/// An idle refresh whose version recorded a pass less than
/// `HEARTBEAT_EVERY` ago writes nothing: `refreshed_at` and the state row's
/// version stay. One whose record is older records itself, and a newer
/// version whose record is older than the interval but within
/// `NEWER_STALE_AFTER` still stands this one down.
#[tokio::test]
async fn an_idle_refresh_records_itself_at_most_every_heartbeat() {
    let Some(fx) = Fx::new("itemofferheartbeat").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.settle().await;
    let state = || async {
        sqlx::query_as::<_, (NaiveDateTime, String, String)>(
            "SELECT refreshed_at, xmin::text, ctid::text FROM shop.item_offer_state",
        )
        .fetch_one(&fx.pool)
        .await
        .unwrap()
    };
    let heartbeat = trade_listing::HEARTBEAT_EVERY.as_secs_f64();

    fx.sql("UPDATE shop.item_offer_state SET refreshed_at = refreshed_at - interval '10 seconds'")
        .await;
    let before = state().await;
    assert_eq!(fx.refresh().await, Refreshed::Idle);
    assert_eq!(state().await, before, "a fresh heartbeat is not rewritten");

    fx.sql(&format!(
        "UPDATE shop.item_offer_state SET refreshed_at = refreshed_at - make_interval(secs => {})",
        heartbeat + 5.0
    ))
    .await;
    assert_eq!(fx.refresh().await, Refreshed::Idle);
    let quiet: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM timezone('UTC', clock_timestamp()) - refreshed_at)::float8 \
         FROM shop.item_offer_state",
    )
    .fetch_one(&fx.pool)
    .await
    .unwrap();
    assert!(quiet < 5.0, "the idle pass recorded itself: {quiet} s ago");

    fx.sql(&format!(
        "UPDATE shop.item_offer_state SET version = {}, \
             refreshed_at = timezone('UTC', clock_timestamp()) - make_interval(secs => {})",
        item_offer::VERSION + 1,
        heartbeat * 1.5
    ))
    .await;
    assert_eq!(fx.refresh().await, Refreshed::StoodDown, "a newer refresh");
    fx.sql(&format!(
        "UPDATE shop.item_offer_state SET version = {}; \
         UPDATE shop.trade_listing_state SET predicate_version = {}, \
             drained_at = timezone('UTC', clock_timestamp()) - make_interval(secs => {}) \
         WHERE network = 'matic'",
        item_offer::VERSION,
        trade_listing::PREDICATE_VERSION + 1,
        heartbeat * 1.5
    ))
    .await;
    assert_eq!(
        fx.refresh().await,
        Refreshed::StoodDown,
        "a newer legs drain"
    );
    fx.drop().await;
}

/// Two refreshes on skewed clocks: the later one's lower cutoff never moves
/// the published cutoff back, and its decision, a superset, is still
/// served exactly through the reader's clock.
#[tokio::test]
async fn the_cutoff_never_moves_back() {
    let Some(fx) = Fx::new("itemoffercutoff").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.item_order_at(
        "matic",
        POLY,
        0,
        CREATOR,
        2,
        USD,
        -15 * MINUTE,
        -24 * 60 * MINUTE,
    )
    .await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let cutoff = async || -> NaiveDateTime {
        sqlx::query_scalar("SELECT cutoff FROM shop.item_offer_state")
            .fetch_one(&fx.pool)
            .await
            .unwrap()
    };
    fx.refresh_at(fx.now - 10 * MINUTE).await;
    assert_eq!(cutoff().await, clock(fx.now - 10 * MINUTE));
    assert_eq!(fx.count("SELECT count(*) FROM shop.item_offer").await, 1);
    fx.sql("UPDATE shop.items SET name = 'Renamed'").await;
    // A host twenty minutes behind keeps the trade that expired fifteen
    // minutes ago: a superset the reader's clock filters.
    assert!(matches!(
        fx.refresh_at(fx.now - 20 * MINUTE).await,
        Refreshed::Keyed { keys: 1 }
    ));
    assert_eq!(cutoff().await, clock(fx.now - 10 * MINUTE));
    assert_eq!(fx.count("SELECT count(*) FROM shop.item_offer").await, 2);
    fx.compare("decided behind").await;
    // An idle pass decides nothing, so its clock moves nothing; a later
    // decision moves the cutoff forward and leaves the expired trade out.
    assert_eq!(fx.refresh_at(fx.now - 5 * MINUTE).await, Refreshed::Idle);
    assert_eq!(cutoff().await, clock(fx.now - 10 * MINUTE));
    fx.sql("UPDATE shop.items SET name = 'Again'").await;
    assert!(matches!(
        fx.refresh_at(fx.now - 5 * MINUTE).await,
        Refreshed::Keyed { keys: 1 }
    ));
    assert_eq!(cutoff().await, clock(fx.now - 5 * MINUTE));
    assert_eq!(fx.count("SELECT count(*) FROM shop.item_offer").await, 1);
    fx.compare("decided ahead").await;
    fx.drop().await;
}

/// Renaming an item republishes its rows, and only its, at a new
/// generation; a refresh that changes no row keeps the generation.
#[tokio::test]
async fn a_renamed_item_republishes_its_rows_at_a_new_generation() {
    let Some(fx) = Fx::new("itemoffergeneration").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.item("matic", POLY, 1, CREATOR, true).await;
    fx.item_order("matic", POLY, 0, CREATOR, 2, USD).await;
    fx.item_order("matic", POLY, 1, CREATOR, 2, USD).await;
    fx.settle().await;
    let built = fx.generations().await;
    let g1 = fx.state_generation().await;
    assert!(built.iter().all(|(_, g)| *g == g1), "{built:?}");
    // An entry that changes no row: the generation stays.
    fx.sql(&format!(
        "INSERT INTO shop.item_offer_dirty (kind, network, contract_address, item_id) VALUES ('item', 'matic', '{POLY}', 1)"
    ))
    .await;
    assert!(matches!(fx.refresh().await, Refreshed::Keyed { keys: 1 }));
    assert_eq!(fx.state_generation().await, g1);
    assert_eq!(fx.generations().await, built);
    fx.sql("UPDATE shop.items SET name = 'Renamed' WHERE item_id = 0")
        .await;
    assert!(matches!(fx.refresh().await, Refreshed::Keyed { keys: 1 }));
    let g2 = fx.state_generation().await;
    assert!(g2 > g1);
    for (row, generation) in fx.generations().await {
        let want = if row.contains(&format!("|{POLY}|0|")) {
            g2
        } else {
            g1
        };
        assert_eq!(generation, want, "{row}");
    }
    let name: String = sqlx::query_scalar("SELECT name FROM shop.item_offer WHERE item_id = 0")
        .fetch_one(&fx.pool)
        .await
        .unwrap();
    assert_eq!(name, "Renamed");
    // Idle: nothing owed, nothing written.
    assert_eq!(fx.refresh().await, Refreshed::Idle);
    assert_eq!(fx.state_generation().await, g2);
    fx.drop().await;
}

/// A `collection` entry is mapped whole by the refresh, however many open
/// legs its contract has (the reader's cap is the reader's): one entry over
/// it is consumed by the next refresh and re-decides every key.
#[tokio::test]
async fn a_collection_entry_is_mapped_whole() {
    let Some(fx) = Fx::new("itemoffercollection").await else {
        return;
    };
    for i in 0..12 {
        fx.item("matic", POLY, i, CREATOR, true).await;
        fx.item_order("matic", POLY, i, CREATOR, 2, USD).await;
    }
    fx.settle().await;
    fx.sql(&format!(
        "UPDATE shop.collections SET minters = '{{}}' WHERE contract_address = '{POLY}'"
    ))
    .await;
    assert_eq!(fx.refresh().await, Refreshed::Keyed { keys: 12 });
    assert_eq!(fx.journal().await, Vec::<String>::new());
    assert_eq!(fx.count("SELECT count(*) FROM shop.item_offer").await, 0);
    fx.compare("revoked").await;
    fx.drop().await;
}

/// The mappings read the open accepted legs only: a `collection` entry on
/// a contract with fifty expired item orders and one open one fetches at
/// most nine legs from the heap (the expiry is a key of
/// `trade_listing_legs_offer_item`), and an `nft` entry on an item with
/// fifty orders of other tokens maps exactly the token's item.
#[tokio::test]
async fn the_mappings_read_only_open_accepted_legs() {
    let Some(fx) = Fx::new("itemoffermapcost").await else {
        return;
    };
    for i in 0..50 {
        fx.item("matic", POLY, i, CREATOR, true).await;
        fx.item_order_at(
            "matic",
            POLY,
            i,
            CREATOR,
            2,
            USD,
            -60 * MINUTE,
            -24 * 60 * MINUTE,
        )
        .await;
    }
    fx.item_order("matic", POLY, 7, CREATOR, 2, USD).await;
    fx.item("matic", BOTH, 1, CREATOR, true).await;
    for issued in 1..=50 {
        let token = fx.token(1, issued).await;
        fx.own_nft("matic", BOTH, &token, HOLDER).await;
        fx.nft_order("matic", BOTH, &token, HOLDER, 2, USD).await;
    }
    let asked = fx.token(1, 51).await;
    fx.own_nft("matic", BOTH, &asked, HOLDER).await;
    fx.nft_order("matic", BOTH, &asked, HOLDER, 2, USD).await;
    // Legacy resales on both contracts, as on dcl.dev, where they are 97%
    // of the legs: in the generic indexes' ranges, not in the partial one.
    fx.resales(POLY, 2_000).await;
    fx.resales(BOTH, 2_000).await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    fx.sql("ANALYZE shop.trade_listing_legs").await;
    let map =
        async |entries: &[(&str, &str, Option<&str>)]| -> (Vec<(String, String, String)>, Value) {
            let kinds: Vec<&str> = entries.iter().map(|e| e.0).collect();
            let networks: Vec<&str> = entries.iter().map(|_| "matic").collect();
            let contracts: Vec<&str> = entries.iter().map(|e| e.1).collect();
            let tokens: Vec<Option<&str>> = entries.iter().map(|e| e.2).collect();
            let nones: Vec<Option<Uuid>> = entries.iter().map(|_| None).collect();
            let items: Vec<Option<&str>> = entries.iter().map(|_| None).collect();
            let bind = |q: &str| {
                sqlx::query(sqlx::AssertSqlSafe(q.to_string()))
                    .bind(kinds.clone())
                    .bind(networks.clone())
                    .bind(nones.clone())
                    .bind(nones.clone())
                    .bind(contracts.clone())
                    .bind(tokens.clone())
                    .bind(items.clone())
                    .bind(clock(fx.now - 10 * MINUTE))
            };
            let mut tx = fx.pool.begin().await.unwrap();
            // The plan of the index's reads, not the planner's choice on a
            // table this small: PR 2's plan test and the dcl.dev measurement
            // hold that.
            sqlx::query("SET LOCAL enable_seqscan = off")
                .execute(&mut *tx)
                .await
                .unwrap();
            let mut keys: Vec<(String, String, String)> = bind(&item_offer::mapped_keys_sql())
                .fetch_all(&mut *tx)
                .await
                .unwrap()
                .into_iter()
                .map(|r| {
                    use sqlx::Row;
                    (r.get(0), r.get(1), r.get(2))
                })
                .collect();
            keys.sort();
            let plan: Value = bind(&format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
                item_offer::mapped_keys_sql()
            ))
            .fetch_one(&mut *tx)
            .await
            .map(|r| {
                use sqlx::Row;
                r.get(0)
            })
            .unwrap();
            tx.rollback().await.unwrap();
            (keys, plan)
        };
    /// The legs heap tuples the scans of `trade_listing_legs_offer_item`
    /// fetched, over every loop.
    fn fetched(node: &Value) -> f64 {
        let own = if node["Index Name"] == "trade_listing_legs_offer_item" {
            let loops = node["Actual Loops"].as_f64().unwrap_or(1.0);
            match node["Node Type"].as_str() {
                Some("Index Only Scan") => node["Heap Fetches"].as_f64().unwrap_or_default(),
                _ => {
                    (node["Actual Rows"].as_f64().unwrap_or_default()
                        + node["Rows Removed by Filter"].as_f64().unwrap_or_default())
                        * loops
                }
            }
        } else {
            0.0
        };
        own + node["Plans"]
            .as_array()
            .map_or(0.0, |plans| plans.iter().map(fetched).sum())
    }
    fn uses_index(node: &Value) -> bool {
        node["Index Name"] == "trade_listing_legs_offer_item"
            || node["Plans"]
                .as_array()
                .is_some_and(|plans| plans.iter().any(uses_index))
    }
    let (keys, plan) = map(&[("collection", POLY, None)]).await;
    assert_eq!(
        keys,
        vec![("matic".to_string(), POLY.to_string(), "7".to_string())]
    );
    assert!(uses_index(&plan[0]["Plan"]), "{plan}");
    let fetches = fetched(&plan[0]["Plan"]);
    eprintln!("collection mapping: {fetches} legs fetched from the heap");
    assert!(fetches <= 9.0, "collection: {fetches} legs fetched: {plan}");
    let (keys, _) = map(&[("nft", BOTH, Some(&asked))]).await;
    assert_eq!(
        keys,
        vec![("matic".to_string(), BOTH.to_string(), "1".to_string())]
    );
    // Once no open order sells the token, it maps nothing.
    fx.sql(&format!(
        "UPDATE shop.trades SET expires_at = '{}' WHERE id IN (SELECT trade_id FROM shop.trade_assets \
         WHERE contract_address = '{BOTH}')",
        clock(fx.now - 60 * MINUTE)
    ))
    .await;
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let (keys, _) = map(&[("nft", BOTH, Some(&asked))]).await;
    assert_eq!(keys, Vec::new(), "no open order sells the token");
    fx.drop().await;
}

/// A trade leg stored under another key than its candidate's (an
/// `item_offer_trade_key` collision a keyed pass guards against) gives way
/// to the candidate when the candidate's key is re-decided.
#[tokio::test]
async fn a_trade_leg_stored_under_another_key_gives_way_to_its_candidate() {
    let Some(fx) = Fx::new("itemoffermoved").await else {
        return;
    };
    fx.item("matic", POLY, 1, CREATOR, true).await;
    fx.item("matic", POLY, 2, CREATOR, true).await;
    fx.item_order("matic", POLY, 1, CREATOR, 2, USD).await;
    fx.settle().await;
    fx.clear_journal().await;
    fx.sql(&format!(
        "UPDATE shop.item_offer SET item_id = 2 WHERE contract_address = '{POLY}' AND item_id = 1"
    ))
    .await;
    fx.sql(&format!(
        "INSERT INTO shop.item_offer_dirty (kind, network, contract_address, item_id) \
         VALUES ('item', 'matic', '{POLY}', 1)"
    ))
    .await;
    assert_eq!(fx.refresh().await, Refreshed::Keyed { keys: 1 });
    assert_eq!(
        fx.count("SELECT count(*) FROM shop.item_offer WHERE item_id = 2")
            .await,
        0,
        "the leg's row under the other key is gone"
    );
    fx.compare("moved").await;
    fx.drop().await;
}

/// A plan node's type, join type, relation, index and index condition.
struct PlanNode {
    kind: String,
    join: String,
    relation: String,
    index: String,
    cond: String,
}

/// Each plan node under `node`.
fn plan_nodes(node: &Value, out: &mut Vec<PlanNode>) {
    let text = |k: &str| node[k].as_str().unwrap_or_default().to_string();
    out.push(PlanNode {
        kind: text("Node Type"),
        join: text("Join Type"),
        relation: text("Relation Name"),
        index: text("Index Name"),
        cond: text("Index Cond"),
    });
    for child in node["Plans"].as_array().into_iter().flatten() {
        plan_nodes(child, out);
    }
}

/// `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` of `sql`, binding the keys
/// when given.
async fn explain_publish(
    conn: &mut sqlx::PgConnection,
    sql: &str,
    keys: Option<&(Vec<String>, Vec<String>, Vec<String>)>,
) -> Value {
    let mut query = sqlx::query_scalar::<_, Value>(sqlx::AssertSqlSafe(format!(
        "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {sql}"
    )));
    if let Some((networks, contracts, items)) = keys {
        query = query.bind(networks).bind(contracts).bind(items);
    }
    query.fetch_one(conn).await.unwrap()
}

/// A publication pairs a stored row and a candidate by their key before it
/// compares every column. On a few thousand stored offers, a keyed pass's
/// deletes and insert check read `shop.item_offer` only through its
/// indexes, and a full build's anti joins are hash joins. On the row
/// comparison alone, each was a nested loop over both sides: quadratic for a
/// full build, and a read of the whole table for a keyed pass.
#[tokio::test]
async fn a_publication_pairs_its_rows_by_key() {
    const OFFERS: i64 = 3_000;
    let Some(fx) = Fx::new("itemofferpublish").await else {
        return;
    };
    fx.item("matic", POLY, 0, CREATOR, true).await;
    fx.sql(&format!(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, \
             total_supply, max_supply, available, price, image, name, category, body_shapes, \
             search_is_collection_approved, search_is_store_minter, created_at, updated_at, reviewed_at, mirrored_at) \
         SELECT 'matic', '{POLY}', g, 137, 'wearable_v2', 'urn:publish:' || g, '{CREATOR}', 'common', 0, 10, 10, \
                1000000000000000000, 'img', 'Item ' || g, 'hat', ARRAY['BaseMale'], true, true, 1600000000 + g, \
                0, 0, timezone('UTC', now()) \
         FROM generate_series(1, {OFFERS}) g"
    ))
    .await;
    for i in 1..=5 {
        fx.item_order("matic", POLY, i, CREATOR, 2, USD).await;
    }
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let started = std::time::Instant::now();
    assert!(matches!(fx.refresh().await, Refreshed::Built { .. }));
    let built = started.elapsed();
    let stored = fx.count("SELECT count(*) FROM shop.item_offer").await;
    assert!(stored > OFFERS, "{stored} offers stored");
    eprintln!("full build of {stored} offers: {} ms", built.as_millis());
    fx.sql("ANALYZE shop.item_offer").await;
    let cutoff = clock(fx.now - 10 * MINUTE);

    let staged: Vec<(String, String, String)> = (1..=10)
        .map(|i| ("matic".to_string(), POLY.to_string(), i.to_string()))
        .collect();
    let keys = (
        vec!["matic".to_string(); 10],
        vec![POLY.to_string(); 10],
        (1..=10).map(|i| i.to_string()).collect::<Vec<_>>(),
    );
    let publish = item_offer::publish_sql(true);
    let mut tx = fx.pool.begin().await.unwrap();
    item_offer::stage_candidates(&mut tx, cutoff, Some(&staged))
        .await
        .unwrap();
    let keyed = [
        (
            "keys' delete",
            explain_publish(&mut tx, &publish.stale, Some(&keys)).await,
        ),
        (
            "moved legs' delete",
            explain_publish(&mut tx, publish.moved.as_deref().unwrap(), None).await,
        ),
        (
            "insert check",
            explain_publish(&mut tx, &format!("SELECT count(*) {}", publish.new), None).await,
        ),
    ];
    tx.rollback().await.unwrap();
    // Every plan is checked before the test fails, so a failure names each
    // statement that went wrong.
    let mut wrong = Vec::new();
    // The plan's nodes, after printing its time, its buffers and how it
    // reads `shop.item_offer`.
    let report = |scope: &str, label: &str, plan: &Value| -> Vec<PlanNode> {
        let top = &plan[0]["Plan"];
        let buffers = top["Shared Hit Blocks"].as_f64().unwrap_or_default()
            + top["Shared Read Blocks"].as_f64().unwrap_or_default();
        let mut nodes = Vec::new();
        plan_nodes(top, &mut nodes);
        let reads: Vec<String> = nodes
            .iter()
            .filter(|n| n.relation == "item_offer" && n.kind != "ModifyTable")
            .map(|n| format!("{} {}", n.kind, n.index).trim().to_string())
            .collect();
        eprintln!(
            "{scope} {label}: {} ms, {buffers} shared buffers, shop.item_offer by {reads:?}",
            plan[0]["Execution Time"].as_f64().unwrap_or_default()
        );
        nodes
    };
    for (label, plan) in &keyed {
        let nodes = report("keyed", label, plan);
        if nodes
            .iter()
            .any(|n| n.kind == "Seq Scan" && n.relation == "item_offer")
        {
            wrong.push(format!("keyed {label} scans shop.item_offer: {plan}"));
        }
    }

    let publish = item_offer::publish_sql(false);
    let mut tx = fx.pool.begin().await.unwrap();
    item_offer::stage_candidates(&mut tx, cutoff, None)
        .await
        .unwrap();
    let full = [
        (
            "delete",
            explain_publish(&mut tx, &publish.stale, None).await,
        ),
        (
            "insert check",
            explain_publish(&mut tx, &format!("SELECT count(*) {}", publish.new), None).await,
        ),
    ];
    tx.rollback().await.unwrap();
    for (label, plan) in &full {
        let nodes = report("full build", &format!("{label} over {stored} offers"), plan);
        let anti: Vec<&str> = nodes
            .iter()
            .filter(|n| n.join.ends_with("Anti"))
            .map(|n| n.kind.as_str())
            .collect();
        if anti.is_empty() || anti.iter().any(|kind| *kind != "Hash Join") {
            wrong.push(format!("full build {label}: anti joins {anti:?}: {plan}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    fx.drop().await;
}

/// The decision names a leg's network as `lower(l.network)`, on the promise
/// that every leg's `network_key` is `lower(network)`. Both of the drain's
/// writes keep it, the rebuild and the drain of journaled trades, for a
/// network spelled in mixed case and one with a non-ASCII letter. That one
/// becomes a Polygon leg only where the database's `lower` folds it to
/// `matic`, and then under `matic`.
#[tokio::test]
async fn every_leg_the_drains_write_keys_its_network_in_lower_case() {
    const SPELLINGS: [&str; 3] = ["Matic", "MATİC", "MATIC"];
    let Some(fx) = Fx::new("itemofferlegsnetwork").await else {
        return;
    };
    fx.item("matic", POLY, 1, CREATOR, true).await;
    let folds: bool = sqlx::query_scalar("SELECT lower('MATİC') = 'matic'")
        .fetch_one(&fx.pool)
        .await
        .unwrap();
    let spelled = || async {
        let mut trades = Vec::new();
        for spelling in SPELLINGS {
            let t = fx.item_order("matic", POLY, 1, CREATOR, 2, USD).await;
            sqlx::query("UPDATE shop.trades SET network = $2 WHERE id = $1")
                .bind(t.id)
                .bind(spelling)
                .execute(&fx.pool)
                .await
                .unwrap();
            trades.push((spelling, t.id));
        }
        trades
    };
    let check = |label: &'static str, trades: Vec<(&'static str, Uuid)>| {
        let fx = &fx;
        async move {
            let off = fx
                .count("SELECT count(*) FROM shop.trade_listing_legs WHERE network_key IS DISTINCT FROM lower(network)")
                .await;
            assert_eq!(
                off, 0,
                "{label}: legs whose network_key isn't lower(network)"
            );
            for (spelling, id) in trades {
                let legs = fx
                    .count(&format!(
                        "SELECT count(*) FROM shop.trade_listing_legs WHERE trade_id = '{id}'"
                    ))
                    .await;
                let expected = i64::from(spelling != "MATİC" || folds);
                assert_eq!(
                    legs, expected,
                    "{label}: legs of the trade spelled {spelling}"
                );
            }
        }
    };

    let rebuilt = spelled().await;
    let drained = trade_listing::drain(&fx.pool, ChainNet::Matic)
        .await
        .unwrap();
    assert!(
        matches!(drained, trade_listing::Drained::Rebuilt { .. }),
        "{drained:?}"
    );
    check("rebuild", rebuilt.clone()).await;

    let journaled = spelled().await;
    let drained = trade_listing::drain(&fx.pool, ChainNet::Matic)
        .await
        .unwrap();
    assert!(
        matches!(drained, trade_listing::Drained::Trades { .. }),
        "{drained:?}"
    );
    check("journaled trades", journaled).await;
    check("journaled trades, the rebuilt ones", rebuilt).await;
    fx.drop().await;
}

/// The whole decision reads the accepted legs through
/// `trade_listing_legs_offer_item`, by `lower(network)` and the cutoff, under
/// both plan cache modes, on the dev database's mix (each network about half
/// the legs, 97% of them MANA resales). Naming the network as `network_key`
/// instead, the planner ANDs that index with another legs index read over a
/// whole network: `trade_listing_legs_sent_asset` on the dev database,
/// `trade_listing_legs_kind_created` here. The other legs indexes still serve
/// the journal's probes by asset or token.
#[tokio::test]
async fn the_whole_decision_reads_the_accepted_legs_through_their_index() {
    const ACCEPTED: i64 = 100;
    const RESALES: i64 = 3_000;
    let Some(fx) = Fx::new("itemofferdecisionplan").await else {
        return;
    };
    // Both networks' legs, as on dcl.dev: each about half of the table, the
    // resales most of it and outside the partial index.
    for (network, contract) in [("ethereum", ETH), ("matic", POLY)] {
        for i in 1..=ACCEPTED {
            fx.item(network, contract, i, CREATOR, true).await;
            fx.item_order(network, contract, i, CREATOR, 2, USD).await;
        }
        fx.resales_on(network, UNAPPROVED, RESALES).await;
    }
    for net in ChainNet::ALL {
        trade_listing::drain(&fx.pool, net).await.unwrap();
    }
    let legs = fx
        .count("SELECT count(*) FROM shop.trade_listing_legs")
        .await;
    assert_eq!(legs, 2 * (ACCEPTED + RESALES));
    fx.sql("ANALYZE").await;
    let cutoff = clock(fx.now - 10 * MINUTE);

    let mut wrong = Vec::new();
    for mode in ["force_custom_plan", "force_generic_plan"] {
        let mut conn = fx.pool.acquire().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET plan_cache_mode = {mode}; PREPARE whole_decision(timestamp) AS {}",
            item_offer::decision_sql(false)
        )))
        .execute(&mut *conn)
        .await
        .unwrap();
        let plan: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (FORMAT JSON) EXECUTE whole_decision('{cutoff}')"
        )))
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        sqlx::raw_sql("DEALLOCATE whole_decision; RESET plan_cache_mode")
            .execute(&mut *conn)
            .await
            .unwrap();
        let mut nodes = Vec::new();
        plan_nodes(&plan[0]["Plan"], &mut nodes);
        let legs: Vec<String> = nodes
            .iter()
            .filter(|n| {
                n.relation == "trade_listing_legs"
                    || n.index.starts_with("trade_listing_legs")
                    || n.kind == "BitmapAnd"
            })
            .map(|n| format!("{} {} {} [{}]", n.kind, n.relation, n.index, n.cond))
            .collect();
        if !nodes.iter().any(|n| {
            n.index == "trade_listing_legs_offer_item" && n.cond.contains("lower(network)")
        }) {
            wrong.push(format!(
                "{mode}: the accepted legs aren't read by lower(network) on their index: {legs:#?}"
            ));
        }
        if nodes.iter().any(|n| n.kind == "BitmapAnd") {
            wrong.push(format!("{mode}: a BitmapAnd: {legs:#?}"));
        }
        // The offers' probes read a leg by its asset or token; any other
        // read of another legs index on `network_key` takes a whole network.
        if nodes.iter().any(|n| {
            n.index.starts_with("trade_listing_legs_")
                && n.index != "trade_listing_legs_offer_item"
                && n.cond.contains("network_key")
                && !["asset_id", "token_num"]
                    .iter()
                    .any(|probe| n.cond.contains(probe))
        }) {
            wrong.push(format!(
                "{mode}: another legs index read across a network: {legs:#?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    fx.drop().await;
}

#[test]
fn the_decision_is_cached_only_after_installing_the_served_chains() {
    use std::borrow::Cow;
    // Installing the testnet pair is irreversible within this process.
    const CHILD: &str = "CATALYST_ITEM_OFFER_CACHE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                concat!(
                    module_path!(),
                    "::the_decision_is_cached_only_after_installing_the_served_chains"
                )
                .trim_start_matches(concat!(env!("CARGO_CRATE_NAME"), "::")),
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return;
    }
    let mainnet = item_offer::decision_sha256();
    assert!(matches!(mainnet, Cow::Owned(_)));
    assert!(matches!(item_offer::decision_sha256(), Cow::Owned(_)));
    catalog::install_served_chains(&crate::market::chain_walk::IndexSettings {
        chain_id_ethereum: 11_155_111,
        chain_id_matic: 80_002,
        ..Default::default()
    });
    let Cow::Borrowed(installed) = item_offer::decision_sha256() else {
        panic!("the installed fingerprint must be cached");
    };
    assert_ne!(installed, mainnet);
    catalog::install_served_chains(&Default::default());
    assert_eq!(catalog::served_chains(), (11_155_111, 80_002));
    assert!(std::ptr::eq(
        installed,
        item_offer::decision_sha256().as_ref()
    ));
}

/// The decision statement is pinned to its version: a change to it, or to a
/// constant it inlines, fails here until `VERSION` is bumped and the pin
/// updated, so a deployed refresh rebuilds offers an older rule decided.
#[test]
fn the_decision_is_pinned_to_its_version() {
    assert_eq!(
        (item_offer::VERSION, item_offer::decision_sha256().as_ref()),
        (
            2,
            "5bcc45f290cdf7fb9004739342c62c4b0b6c913139706b0b1779bbc8b7362876"
        )
    );
}

#[path = "item_offer_reader_tests.rs"]
mod reader;
