//! The shop's settings: the marketplace, the economy, credits and the shop fold.

use std::num::{NonZeroU32, NonZeroU64};

/// The relay's default burst limit: 30 requests per client per minute.
pub const DEFAULT_RELAY_MAX_REQUESTS: NonZeroU32 = NonZeroU32::new(30).unwrap();
pub const DEFAULT_RELAY_WINDOW_MS: NonZeroU64 = NonZeroU64::new(60_000).unwrap();

use clap::Args;

use crate::config::{DEFAULT_MANA_PRICE_MAX_STALENESS_SECS, DEFAULT_WERT_SIGN_REQUESTS_PER_MINUTE};

/// The marketplace's upstreams: the subgraph readers, the trades mirror and the profile CDN.
#[derive(Args, Clone, Debug)]
pub struct MarketUpstreamsConfig {
    // marketplace: subgraph readers, the trades mirror and the profile CDN.
    /// L1 collections subgraph, read by the collections mirror and the
    /// lambdas catalogue's fallback. `NODE_POSTURE=mirror` sets it on every
    /// chain pair; on mainnet it stays set for that fallback even where the
    /// collections index owns the network.
    #[arg(long, env = "ETH_COLLECTIONS_SUBGRAPH_URL")]
    pub eth_collections_subgraph_url: Option<String>,

    /// L2 collections subgraph; `NODE_POSTURE=mirror` sets it as it sets
    /// the L1 one, for Polygon.
    #[arg(long, env = "MATIC_COLLECTIONS_SUBGRAPH_URL")]
    pub matic_collections_subgraph_url: Option<String>,

    /// L1 marketplace subgraph (LAND before the indexes publish, and DCL
    /// NAMEs on a node that does not walk the nft index);
    /// `NODE_POSTURE=mirror` sets lamb2's default off mainnet. A node that walks the
    /// index reads its NAMEs there and never asks it. Without either, the
    /// NAME routes answer the 503 envelope, profiles and outfits claim no
    /// name, and `WORLDS_WRITES_ENABLED=true` refuses to start unless
    /// `IGNORE_BLOCKCHAIN_ACCESS_CHECKS=true`.
    #[arg(long, env = "MARKETPLACE_SUBGRAPH_URL")]
    pub marketplace_subgraph_url: Option<String>,

    /// The marketplace API `/v1/trades` list to mirror; unset attaches no job.
    #[arg(long, env = "TRADES_SYNC_UPSTREAM_URL")]
    pub trades_sync_upstream_url: Option<String>,

    /// Pause between trades mirror passes (floored to 60).
    #[arg(long, env = "TRADES_SYNC_INTERVAL_SECS", default_value_t = 900)]
    pub trades_sync_interval_secs: u64,

    /// Pages of 100 new trades (one detail fetch each) the trades mirror pays
    /// for per tick, and its page requests per tick when the upstream honours
    /// paging; bounds the upstream traffic of a catch-up. 0 = unbounded.
    #[arg(long, env = "TRADES_SYNC_PAGES_PER_RUN", default_value_t = 50)]
    pub trades_sync_pages_per_run: usize,

    /// The marketplace API whose discounted listings carry the creator coupons
    /// to import (`/v3/catalog/unified?discounted=true`); unset attaches no
    /// job. Each coupon is verified as `POST /v1/coupons` verifies one, so the
    /// upstream only carries it. Needs `DATA_WRITES_ENABLED` and a
    /// `TRADE_RPC_URLS` entry for the coupon's chain.
    #[arg(long, env = "COUPONS_SYNC_UPSTREAM_URL")]
    pub coupons_sync_upstream_url: Option<String>,

    /// Pause between coupon import ticks (floored to 60).
    #[arg(long, env = "COUPONS_SYNC_INTERVAL_SECS", default_value_t = 900)]
    pub coupons_sync_interval_secs: u64,

    /// Upstream page requests one coupon import tick makes. 0 = unbounded.
    #[arg(long, env = "COUPONS_SYNC_PAGES_PER_RUN", default_value_t = 10)]
    pub coupons_sync_pages_per_run: usize,

    /// Coupons one import tick asks their CouponManager about. 0 = unbounded.
    #[arg(long, env = "COUPONS_SYNC_VALIDATIONS_PER_RUN", default_value_t = 50)]
    pub coupons_sync_validations_per_run: usize,

    /// Development only: read `shop.trades` before the trades mirror's first
    /// complete pass, and past its freshness budget. The Shop then shows
    /// whatever part of the order book has arrived (prices missing or stale),
    /// which no deployment may serve.
    #[arg(long, env = "TRADES_SERVE_PARTIAL", default_value_t = false, action = clap::ArgAction::Set)]
    pub trades_serve_partial: bool,

    /// Avatar snapshots become `<base>/entities/<id>/{face,body}.png` when
    /// set; unset they point at this node's `/profile-images`.
    #[arg(long, env = "PROFILE_CDN_BASE_URL")]
    pub profile_cdn_base_url: Option<String>,

    /// NFT ownership indexer (`POST <base>/wallets/<owner>/networks/<network>/nfts`)
    /// for an owner's third-party holdings; unset, they are read over each
    /// network's JSON-RPC (`TRADE_RPC_URLS`, `ETH_RPC_URL`, `RPC_ENDPOINT_POLYGON`).
    /// `NODE_POSTURE=mirror` refuses to start with it empty.
    #[arg(long, env = "NFT_WORKER_BASE_URL")]
    pub nft_worker_base_url: Option<String>,

    /// Take this node's extended filters on `/lambdas/collections/wearables`
    /// (`collectionType`, `category`, `rarity`, `name`, `orderBy`,
    /// `direction`). Off by default to match lamb2.
    #[arg(long, env = "LAMBDAS_CATALOG_EXTENSIONS_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub lambdas_catalog_extensions_enabled: bool,
}

/// The marketplace: the collections and items mirrors, the trade ownership RPCs, the
/// operator bearer, the catalog cache and the chain indexes.
#[derive(Args, Clone, Debug)]
pub struct MarketplaceConfig {
    // marketplace (src/marketplace, the old catalyrst-market surface): the
    // collections and items mirrors, the ownership RPCs of POST /v1/trades,
    // the operator bearer, the catalog page cache and the MANA/USD fallback.
    /// Run the collections and items mirrors over the configured collections subgraphs.
    /// `NODE_POSTURE=mirror` turns it on unless the collections index owns both networks.
    #[arg(long, env = "MARKETPLACE_MIRRORS_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_mirrors_enabled: bool,

    #[arg(long, env = "MARKETPLACE_MIRROR_INTERVAL_SECS", default_value_t = 300)]
    pub marketplace_mirror_interval_secs: u64,

    /// Pages of 1,000 items one mirror tick walks per network; the catch-up backpressure.
    #[arg(long, env = "MARKETPLACE_MIRROR_PAGES_PER_TICK", default_value_t = 50)]
    pub marketplace_mirror_pages_per_tick: usize,

    /// `137=https://polygon...,1=https://eth...`: the per-chain JSON-RPC the
    /// signed-trade ownership check calls; https to a public host, never this
    /// node. Gateway keys sit in the paths, so TRADE_RPC_URLS_FILE is the
    /// intended form (the RPC_ENDPOINT_POLYGON rule).
    #[arg(long, env = "TRADE_RPC_URLS", hide_env_values = true)]
    pub trade_rpc_urls: Option<String>,

    /// Bearer of /v1/admin/* (moderation, disputes, force-cancel); unset refuses them.
    #[arg(long, env = "MARKET_ADMIN_TOKEN", hide_env_values = true)]
    pub market_admin_token: Option<String>,

    /// Bearer of the marketplace historical holdings reads. Unset disables the routes.
    #[arg(long, env = "HISTORICAL_ADMIN_TOKEN", hide_env_values = true)]
    pub historical_admin_token: Option<String>,

    // The Wert card on-ramp (`POST /v1/wert/sign`): all four, or none (the
    // route then answers 503 naming them).
    /// Wert's Ed25519 partner key (32 bytes, hex) for card purchases into a
    /// contract; read from WERT_PRIVATE_KEY_FILE alone.
    #[arg(long, env = "WERT_PRIVATE_KEY", hide_env_values = true)]
    pub wert_private_key: Option<String>,

    /// The key a `publicationFees` signature uses; WERT_PUBLICATION_FEES_PRIVATE_KEY_FILE alone.
    #[arg(
        long,
        env = "WERT_PUBLICATION_FEES_PRIVATE_KEY",
        hide_env_values = true
    )]
    pub wert_publication_fees_private_key: Option<String>,

    /// Wert's partner API, which creates the widget session (`{WERT_API_URL}/create-session`).
    #[arg(long, env = "WERT_API_URL")]
    pub wert_api_url: Option<String>,

    /// Wert's partner API key, sent as `x-api-key`.
    #[arg(long, env = "WERT_API_KEY", hide_env_values = true)]
    pub wert_api_key: Option<String>,

    /// Extra Wert contract tuples as comma-separated `network:address:target`
    /// entries. Networks are ethereum, polygon, amoy and sepolia. Targets
    /// are default and publicationFees.
    #[arg(long, env = "WERT_EXTRA_CONTRACTS")]
    pub wert_extra_contracts: Option<String>,

    /// Wert signing budget per verified wallet for the node, with a 60-second refill window.
    #[arg(long, env = "WERT_SIGN_REQUESTS_PER_MINUTE", default_value_t = DEFAULT_WERT_SIGN_REQUESTS_PER_MINUTE)]
    pub wert_sign_requests_per_minute: NonZeroU32,

    // The Transak card on-ramp (`/v1/transak/*`): all six, or none (the routes
    // then answer 503 naming them).
    /// Transak's partner API (`/v2/refresh-token`, `/v2/order/{id}`).
    #[arg(long, env = "TRANSAK_API_URL")]
    pub transak_api_url: Option<String>,

    /// Transak's API gateway, which creates the widget session (`/v2/auth/session`).
    #[arg(long, env = "TRANSAK_API_GATEWAY_URL")]
    pub transak_api_gateway_url: Option<String>,

    /// Transak's partner API key, sent as `x-api-key`. Never the key
    /// marketplace-server is serving with: each refresh invalidates the
    /// other's token, and marketplace-server does not recover. Use separate
    /// partner credentials, or set the six TRANSAK_* only once
    /// marketplace-server has stopped serving Transak.
    #[arg(long, env = "TRANSAK_API_KEY", hide_env_values = true)]
    pub transak_api_key: Option<String>,

    /// Transak's partner API secret, sent only to refresh the access token.
    #[arg(long, env = "TRANSAK_API_SECRET", hide_env_values = true)]
    pub transak_api_secret: Option<String>,

    /// Bearer of `PUT /v1/transak/access-token`, which forces a token refresh.
    #[arg(
        long,
        env = "TRANSAK_REFRESH_ACCESS_TOKEN_AUTH",
        hide_env_values = true
    )]
    pub transak_refresh_access_token_auth: Option<String>,

    /// The host Transak has registered for the partner (`referrerDomain` of every widget).
    #[arg(long, env = "TRANSAK_REFERRER_DOMAIN")]
    pub transak_referrer_domain: Option<String>,

    /// Lifetime of the v1 catalog page cache. Set to zero to disable it.
    #[arg(long, env = "MARKETPLACE_CATALOG_CACHE_TTL_SECS", default_value_t = 30)]
    pub marketplace_catalog_cache_ttl_secs: u64,

    // The marketplace chain indexes (src/marketplace/{chain_walk,nft_index,
    // trade_events}): eth_getLogs over the TRADE_RPC_URLS entry of each chain
    // (1=, 137=; ETH_RPC_URL for Ethereum when the list has none), the item
    // neighbours they feed and the coupon state reader.
    /// Walk the collections' transfers, the names, the legacy orders and the LAND data.
    #[arg(long, env = "MARKETPLACE_NFT_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_nft_index_enabled: bool,

    /// Walk the off-chain marketplaces' Traded, cancellation and index logs.
    #[arg(long, env = "MARKETPLACE_TRADE_EVENTS_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_trade_events_index_enabled: bool,

    /// Walk Polygon MANA transfers, which confirm tip forwards. Forwards answer
    /// 503 coded `tip-index-unavailable` when no walk can confirm them: no
    /// cursor (off, or on but none five minutes after this API process
    /// starts), a cursor without its whole history (an overridden start
    /// block), or one not advanced for three hours (nothing walks it, or it is
    /// held at a stop block). They answer 503 with `Retry-After` while a
    /// whole-history walk lags or pauses, here or in another process, and while
    /// on for the first five minutes after this API process starts, before the
    /// walk's first pass creates its cursor.
    #[arg(long, env = "MARKETPLACE_MANA_TRANSFERS_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_mana_transfers_index_enabled: bool,

    /// The smallest MANA transfer (wei) a tip forward notifies; smaller ones are refused.
    #[arg(
        long,
        env = "MARKETPLACE_TIP_MIN_AMOUNT_WEI",
        default_value = "1000000000000000000"
    )]
    pub marketplace_tip_min_amount_wei: String,

    /// The oldest transfer (block time before the forward) a tip forward notifies.
    #[arg(long, env = "MARKETPLACE_TIP_MAX_AGE_SECS", default_value_t = 86_400)]
    pub marketplace_tip_max_age_secs: u64,

    /// Tip forwards waiting for the MANA transfer index, across every sender.
    #[arg(long, env = "MARKETPLACE_TIP_MAX_PENDING", default_value_t = 2_000)]
    pub marketplace_tip_max_pending: u64,
    /// Walk Polygon store mints and bids, and Ethereum accepted bids and NAME purchase fees.
    #[arg(long, env = "MARKETPLACE_SALES_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_sales_index_enabled: bool,

    /// Walk the Committee contracts' MemberSet logs into `shop.committee_event` on the Polygon chain
    /// `MARKETPLACE_INDEX_CHAIN_ID_MATIC` names, over that chain's `TRADE_RPC_URLS` entry, else
    /// `RPC_ENDPOINT_POLYGON` where it is the chain `ETH_NETWORK` pairs.
    /// On unless turned off: the builder reads the curation committee from this index
    /// alone, and answers 503 everywhere it needs one while no node publishes it. The
    /// `island` and `journey` postures turn it off, so a node under one of them answers
    /// 503 on every committee decision unless its operator turns it back on.
    #[arg(long, env = "MARKETPLACE_COMMITTEE_INDEX_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    pub marketplace_committee_index_enabled: bool,

    /// Walk the Polygon Third Party Registry for approved providers and publishing slots.
    #[arg(long, env = "MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_third_party_registry_index_enabled: bool,

    /// Walk the collection factories and their collections' events on the Polygon chain
    /// `MARKETPLACE_INDEX_CHAIN_ID_MATIC` names, and on Ethereum mainnet the collections-v1
    /// contracts', into `shop.collection_event`. Polygon reads that chain's `TRADE_RPC_URLS`
    /// entry, else `RPC_ENDPOINT_POLYGON` where it is the chain `ETH_NETWORK` pairs; Ethereum
    /// reads its own `TRADE_RPC_URLS` entry, else `ETH_RPC_URL`.
    #[arg(long, env = "MARKETPLACE_COLLECTIONS_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub marketplace_collections_index_enabled: bool,

    /// The networks whose `shop.collections` and `shop.items` rows the collections index's fold
    /// takes from the collections mirror and writes (`matic`, `ethereum`); empty, it keeps its log
    /// alone.
    #[arg(long, env = "MARKETPLACE_COLLECTIONS_INDEX_OWNS", default_value = "")]
    pub marketplace_collections_index_owns: String,

    /// Pause between the end of one pass and the start of the next, for the nft, trade-events,
    /// MANA transfers, sales, committee, third-party registry, collections and rentals walks
    /// (30 under mirror).
    #[arg(long, env = "MARKETPLACE_INDEX_INTERVAL_SECS", default_value_t = 5)]
    pub marketplace_index_interval_secs: u64,

    /// Pause between two passes of the MANA executions tracker. A pass reads receipts only for
    /// the executions still open, so an idle one costs a database query and no RPC call.
    #[arg(
        long,
        env = "MARKETPLACE_EXECUTIONS_TRACK_INTERVAL_SECS",
        default_value_t = 5
    )]
    pub marketplace_executions_track_interval_secs: u64,

    /// eth_getLogs calls one network's pass may make; the catch-up backpressure.
    #[arg(
        long,
        env = "MARKETPLACE_INDEX_REQUESTS_PER_PASS",
        default_value_t = 100
    )]
    pub marketplace_index_requests_per_pass: usize,

    /// The widest window asked for (the strictest public backend takes 10,000).
    #[arg(
        long,
        env = "MARKETPLACE_INDEX_WINDOW_BLOCKS",
        default_value_t = 10_000
    )]
    pub marketplace_index_window_blocks: u64,

    /// Addresses per eth_getLogs; a refusal of the count halves it for the pass.
    #[arg(long, env = "MARKETPLACE_INDEX_ADDRESS_CHUNK", default_value_t = 1_000)]
    pub marketplace_index_address_chunk: usize,

    /// Development/measurement bound: a fresh cursor starts here (never published).
    #[arg(long, env = "MARKETPLACE_INDEX_START_BLOCK_ETHEREUM")]
    pub marketplace_index_start_block_ethereum: Option<u64>,

    #[arg(long, env = "MARKETPLACE_INDEX_START_BLOCK_MATIC")]
    pub marketplace_index_start_block_matic: Option<u64>,

    /// Development/measurement bound: index no further (never published).
    #[arg(long, env = "MARKETPLACE_INDEX_STOP_BLOCK_ETHEREUM")]
    pub marketplace_index_stop_block_ethereum: Option<u64>,

    #[arg(long, env = "MARKETPLACE_INDEX_STOP_BLOCK_MATIC")]
    pub marketplace_index_stop_block_matic: Option<u64>,

    /// The chains the NFT and trade-events walks read. A catalogue node serves
    /// Ethereum and Polygon mainnet (1/137) or Sepolia and Amoy (11155111/80002).
    /// Unset: the pair `ETH_NETWORK` names.
    #[arg(long, env = "MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM")]
    pub marketplace_index_chain_id_ethereum: Option<i64>,

    #[arg(long, env = "MARKETPLACE_INDEX_CHAIN_ID_MATIC")]
    pub marketplace_index_chain_id_matic: Option<i64>,

    /// `rpc` (default), `shadow` or `portal`. In shadow, each window the RPC
    /// walk accepts is also read from the portal (`CHAIN_LOGS_PORTAL_URL`) in
    /// the background and compared; the walk still reads and commits RPC data
    /// only. In portal, the logs of the windows and addresses chain-lake's
    /// coverage answer admits are read from the portal, and everything else
    /// (the other logs, headers, heads) from the RPC.
    #[arg(long, env = "CHAIN_LOGS_SOURCE", default_value = "rpc", value_parser = ["rpc", "shadow", "portal"])]
    pub chain_logs_source: String,

    /// In portal mode, how long one window's coverage read and portal pages
    /// (limiter waits included) may take before it is read from the RPC
    /// (1 to 600).
    #[arg(long, env = "CHAIN_LOGS_PORTAL_DEADLINE_SECS", default_value_t = 20)]
    pub chain_logs_portal_deadline_secs: u64,

    /// The origin of a portal speaking the SQD portal protocol (the SQD
    /// portal, or chain-lake's): https, or http on loopback; no path.
    #[arg(long, env = "CHAIN_LOGS_PORTAL_URL")]
    pub chain_logs_portal_url: Option<String>,

    #[arg(
        long,
        env = "CHAIN_LOGS_PORTAL_DATASET_ETHEREUM",
        default_value = "ethereum-mainnet"
    )]
    pub chain_logs_portal_dataset_ethereum: String,

    #[arg(
        long,
        env = "CHAIN_LOGS_PORTAL_DATASET_MATIC",
        default_value = "polygon-mainnet"
    )]
    pub chain_logs_portal_dataset_matic: String,

    /// Sent as `x-api-key` to the portal origin only (or
    /// CHAIN_LOGS_PORTAL_API_KEY_FILE).
    #[arg(long, env = "CHAIN_LOGS_PORTAL_API_KEY", hide_env_values = true)]
    pub chain_logs_portal_api_key: Option<String>,

    /// Requests per second to the portal origin (at least 0.01), shared by
    /// every reader of it in the process, burst one.
    #[arg(long, env = "CHAIN_LOGS_PORTAL_MAX_RPS", default_value_t = 1.0)]
    pub chain_logs_portal_max_rps: f64,

    /// Report the portal as holding every log of its datasets: an operator
    /// assertion, labelled as such, never a measurement.
    #[arg(long, env = "CHAIN_LOGS_PORTAL_ASSERT_FULL_HISTORY", default_value_t = false, action = clap::ArgAction::Set)]
    pub chain_logs_portal_assert_full_history: bool,

    /// The Account on-sale rows on a mainnet catalogue: `serve` installs their
    /// capture, builds them and serves the Account page from them; `build`
    /// builds them and keeps the exact reader; `off` stops capture and serving
    /// (turning it on again rebuilds them).
    #[arg(long, env = "ACCOUNT_LISTINGS", default_value = "serve", value_parser = ["serve", "build", "off"])]
    pub account_listings: String,

    /// From one build of the co-ownership neighbours to the next, counted from
    /// the last build's `built_at`, so a restart does not rebuild (min 600).
    #[arg(
        long,
        env = "MARKETPLACE_NEIGHBOURS_INTERVAL_SECS",
        default_value_t = 86_400
    )]
    pub marketplace_neighbours_interval_secs: u64,

    /// Between two CouponManager state reads of the live coupons (min 30).
    #[arg(
        long,
        env = "MARKETPLACE_COUPON_REFRESH_INTERVAL_SECS",
        default_value_t = 300
    )]
    pub marketplace_coupon_refresh_interval_secs: u64,
}

/// The economy (`shop::evm`): the meta-transaction relay, its signers and the NAME custody
/// chain.
#[derive(Args, Clone, Debug)]
pub struct EconomyConfig {
    // economy (src/shop/evm, the old catalyrst-economy env table): the
    // meta-transaction relay policy, the broadcast paths, its signers and
    // the NAME custody chain.
    #[arg(
        long,
        env = "MIN_SALE_VALUE_IN_WEI",
        default_value = "1000000000000000000"
    )]
    pub min_sale_value_in_wei: String,

    #[arg(long, env = "MAX_TRANSACTIONS_PER_DAY", default_value_t = 10)]
    pub max_transactions_per_day: i64,

    /// Free meta-transactions (no sale, no credits spend) the relayer pays for per day across every address; 0 is no limit. Sales are never held back by it.
    #[arg(
        long,
        env = "MAX_RELAYED_TRANSACTIONS_PER_DAY",
        default_value_t = 20_000
    )]
    pub max_relayed_transactions_per_day: i64,

    /// The dApps' contract-addresses JSON (public https); unset, the copy this node serves. The collections mirror admits too.
    #[arg(long, env = "CONTRACT_ADDRESSES_URL")]
    pub contract_addresses_url: Option<String>,

    #[arg(long, env = "CONTRACT_ADDRESSES_CHAIN_KEY", default_value = "matic")]
    pub contract_addresses_chain_key: String,

    #[arg(long, env = "COLLECTIONS_CHAIN_ID", default_value_t = 137)]
    pub collections_chain_id: u64,

    #[arg(
        long,
        env = "COLLECTIONS_FETCH_INTERVAL_MS",
        default_value_t = 3_600_000
    )]
    pub collections_fetch_interval_ms: u64,

    /// The collections chain's JSON-RPC (the old RPC_URL; public https, or
    /// RPC_ENDPOINT_POLYGON_FILE since gateway keys sit in the path); the
    /// content validator's L2 deploy access checks read it too (https only).
    /// Unset or empty: https://rpc.decentraland.org/<polygon|amoy>?project=dcl-one
    /// by ETH_NETWORK, except under NODE_POSTURE island and journey.
    #[arg(long, env = "RPC_ENDPOINT_POLYGON", hide_env_values = true)]
    pub rpc_endpoint_polygon: Option<String>,

    #[arg(long, env = "MAX_GAS_PRICE_ALLOWED_IN_WEI")]
    pub max_gas_price_allowed_in_wei: Option<u128>,

    #[arg(long, env = "MAX_GAS_LIMIT", default_value_t = 1_500_000)]
    pub max_gas_limit: u64,

    /// Relay requests per client in one fixed window (`RATE_LIMIT_WINDOW_MS`),
    /// shared by every relay mount of this process.
    #[arg(long, env = "RATE_LIMIT_MAX_REQUESTS", default_value_t = DEFAULT_RELAY_MAX_REQUESTS)]
    pub rate_limit_max_requests: NonZeroU32,

    /// The relay's fixed per-client window, in milliseconds.
    #[arg(long, env = "RATE_LIMIT_WINDOW_MS", default_value_t = DEFAULT_RELAY_WINDOW_MS)]
    pub rate_limit_window_ms: NonZeroU64,

    /// The highest fee per gas, in wei, the direct relay signer signs: EIP-1559
    /// `max_fee_per_gas`, a legacy `gas_price`. Unset, no cap; required under CREDITS_TRIAL_MODE.
    #[arg(long, env = "RELAYER_MAX_FEE_PER_GAS_WEI")]
    pub relayer_max_fee_per_gas_wei: Option<u128>,

    #[arg(long, env = "OZ_RELAYER_URL")]
    pub oz_relayer_url: Option<String>,

    #[arg(long, env = "OZ_RELAYER_ID")]
    pub oz_relayer_id: Option<String>,

    #[arg(long, env = "OZ_RELAYER_API_KEY", hide_env_values = true)]
    pub oz_relayer_api_key: Option<String>,

    #[arg(long, env = "OZ_RELAYER_SPEED", default_value = "fast")]
    pub oz_relayer_speed: String,

    #[arg(long, env = "OZ_MAX_STATUS_CHECKS", default_value_t = 150)]
    pub oz_max_status_checks: u32,

    #[arg(long, env = "OZ_SLEEP_TIME_BETWEEN_CHECKS_MS", default_value_t = 800)]
    pub oz_sleep_time_between_checks_ms: u64,

    /// Arms the direct signers (RELAYER_PRIVATE_KEY over RPC_ENDPOINT_POLYGON).
    #[arg(long, env = "META_TX_BROADCAST_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub meta_tx_broadcast_enabled: bool,

    /// The relayer EOA's key; RELAYER_PRIVATE_KEY_FILE is the intended form.
    #[arg(long, env = "RELAYER_PRIVATE_KEY", hide_env_values = true)]
    pub relayer_private_key: Option<String>,

    /// The upstream transactions-api a testnet relay forwards to when it has no signer of its own (public
    /// https). A Polygon mainnet relay (COLLECTIONS_CHAIN_ID=137) refuses to start with it.
    #[arg(long, env = "TRANSACTIONS_UPSTREAM_URL")]
    pub transactions_upstream_url: Option<String>,

    #[arg(
        long,
        env = "TRANSACTIONS_UPSTREAM_TIMEOUT_MS",
        default_value_t = 30_000
    )]
    pub transactions_upstream_timeout_ms: u64,

    /// Bearer of the money routes (NAME custody, admin, payments verify); unset refuses them.
    #[arg(long, env = "CATALYRST_ECONOMY_ADMIN_TOKEN", hide_env_values = true)]
    pub catalyrst_economy_admin_token: Option<String>,

    #[arg(long, env = "NAMES_CHAIN_ID", default_value_t = 1)]
    pub names_chain_id: u64,

    /// The NAMEs chain signer: the relayer key on ETH_RPC_URL, signing on NAMES_CHAIN_ID. False keeps ETH_RPC_URL for its readers and signs nothing on that chain.
    #[arg(long, env = "NAMES_SIGNER_ENABLED", default_value_t = true, action = clap::ArgAction::Set)]
    pub names_signer_enabled: bool,

    /// Decimal wei; unset leaves the NAME purchases uncapped.
    #[arg(long, env = "NAMES_MAX_PRICE_WEI")]
    pub names_max_price_wei: Option<String>,

    #[arg(long, env = "RECEIPT_POLL_INTERVAL_MS", default_value_t = 3_000)]
    pub receipt_poll_interval_ms: u64,

    #[arg(long, env = "RECEIPT_TIMEOUT_MS", default_value_t = 180_000)]
    pub receipt_timeout_ms: u64,

    #[arg(long, env = "BROKER_RECONCILE_INTERVAL_MS", default_value_t = 60_000)]
    pub broker_reconcile_interval_ms: u64,

    /// The Chainlink MANA/USD aggregator; unset is the Polygon mainnet one.
    #[arg(long, env = "MANA_USD_AGGREGATOR_ADDRESS")]
    pub mana_usd_aggregator_address: Option<String>,

    #[arg(long, env = "USD_PEGGED_ORACLE_MAX_AGE_SECS", default_value_t = 60)]
    pub usd_pegged_oracle_max_age_secs: u64,

    #[arg(long, env = "USD_PEGGED_SLIPPAGE_BPS", default_value_t = 100)]
    pub usd_pegged_slippage_bps: u64,
}

impl std::fmt::Debug for ShopConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShopConfig").finish_non_exhaustive()
    }
}

/// The shop: credits (Stripe, hCaptcha, the maintenance tick, the authorize signer), the
/// shop-server fold and the CreditUsed index.
#[derive(Args, Clone)]
pub struct ShopConfig {
    // credits (the old catalyrst-credits): the operator bearer, Stripe,
    // hCaptcha, the maintenance tick and the on-chain authorize signer.
    /// The credits operator bearer (or `_FILE`); unset refuses the admin routes.
    #[arg(long, env = "CATALYRST_CREDITS_ADMIN_TOKEN", hide_env_values = true)]
    pub catalyrst_credits_admin_token: Option<String>,

    /// Wallets whose signed requests may read the credits reports (the
    /// cross-wallet credits list and its grant reasons), comma-separated: the
    /// old credits server's `READ_ONLY_ADMIN_ADDRESSES` and
    /// `READ_WRITE_ADMIN_ADDRESSES` together. Empty leaves them to the bearer.
    /// A write admin (`CREDITS_WRITE_ADMIN_ADDRESSES`) reads them too.
    #[arg(long, env = "CREDITS_READ_ADMIN_ADDRESSES", default_value = "")]
    pub credits_read_admin_addresses: String,

    /// Wallets whose signed requests may change the studios (create, rename,
    /// pause, operators, budget) and read what a read admin reads,
    /// comma-separated: the old credits server's `READ_WRITE_ADMIN_ADDRESSES`.
    /// Empty leaves the changes to the bearer. An entry that is not a wallet
    /// address fails startup.
    #[arg(long, env = "CREDITS_WRITE_ADMIN_ADDRESSES", default_value = "")]
    pub credits_write_admin_addresses: String,

    /// Refuse a write admin's wallet-signed change, and a studio operator's
    /// grant, that does not sign its body's SHA-256 (`bodySha256` in the
    /// signed metadata). Off, such a change is accepted with a warning, as the
    /// old server accepted it; a signed hash that does not match the body is
    /// refused either way.
    #[arg(long, env = "CREDITS_ADMIN_WRITES_REQUIRE_BOUND_BODY", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_admin_writes_require_bound_body: bool,

    /// The hCaptcha secret (or `_FILE`); unset skips the token check.
    #[arg(long, env = "CREDITS_CAPTCHA_SECRET", hide_env_values = true)]
    pub credits_captcha_secret: Option<String>,

    #[arg(
        long,
        env = "CREDITS_CAPTCHA_VERIFY_URL",
        default_value = "https://hcaptcha.com/siteverify"
    )]
    pub credits_captcha_verify_url: String,

    /// Shop event dispatch. Shadow measures coverage without posting.
    #[arg(long, env = "SHOP_SLACK_MODE", default_value = "off", value_parser = ["off","shadow","live"])]
    pub shop_slack_mode: String,
    /// UTC Unix seconds. Advance on each explicit live handoff.
    #[arg(long, env = "SHOP_SLACK_ACTIVATED_AT", default_value_t = 0)]
    pub shop_slack_activated_at: i64,
    #[arg(long, env = "SHOP_SLACK_WINDOW_SECS", default_value_t = 300)]
    pub shop_slack_window_secs: i64,
    #[arg(long, env = "SHOP_SLACK_ACTIVITY_CHANNEL_ID")]
    pub shop_slack_activity_channel_id: Option<String>,
    #[arg(long, env = "SHOP_SLACK_OPS_CHANNEL_ID")]
    pub shop_slack_ops_channel_id: Option<String>,
    #[arg(long, env = "SHOP_SLACK_SITES_ORIGIN")]
    pub shop_slack_sites_origin: Option<String>,
    /// Read the bot token from the worker's secret mount only.
    #[arg(long, env = "SHOP_SLACK_BOT_TOKEN", hide_env_values = true)]
    pub shop_slack_bot_token: Option<String>,

    /// The Slack incoming webhook the credits alerts are posted to (or
    /// `_FILE`), a public https URL; unset, each alert is logged at error.
    #[arg(long, env = "CREDITS_ALERTS_SLACK_WEBHOOK", hide_env_values = true)]
    pub credits_alerts_slack_webhook: Option<String>,

    /// Enables the Stripe client (or `_FILE`); unset, the card routes answer 501/503.
    #[arg(long, env = "STRIPE_SECRET_KEY", hide_env_values = true)]
    pub stripe_secret_key: Option<String>,

    /// The Stripe webhook signature secret (or `_FILE`).
    #[arg(long, env = "STRIPE_WEBHOOK_SECRET", hide_env_values = true)]
    pub stripe_webhook_secret: Option<String>,

    /// Must be a public https endpoint when STRIPE_SECRET_KEY is set.
    #[arg(
        long,
        env = "STRIPE_API_BASE",
        default_value = "https://api.stripe.com"
    )]
    pub stripe_api_base: String,

    #[arg(long, env = "CREDITS_CURRENCY", default_value = "usd")]
    pub credits_currency: String,

    #[arg(long, env = "NEW_ACCOUNT_CARD_AGE_DAYS", default_value_t = 7)]
    pub new_account_card_age_days: u32,
    #[arg(
        long,
        env = "NEW_ACCOUNT_CARD_DAILY_LIMIT_USD_CENTS",
        default_value_t = 3000
    )]
    pub new_account_card_daily_limit_usd_cents: u32,
    #[arg(
        long,
        env = "NEW_ACCOUNT_CARD_WEEKLY_LIMIT_USD_CENTS",
        default_value_t = 10000
    )]
    pub new_account_card_weekly_limit_usd_cents: u32,

    #[arg(long, env = "MARKETPLACE_MARKUP_BPS", default_value_t = 2500)]
    pub marketplace_markup_bps: i64,

    /// How old the newest MANA/USD snapshot may be before every credits price
    /// read answers 503. Age runs from CoinGecko's `source_updated_at`, which
    /// trails the poll by about 90 s, so the budget covers one poll interval
    /// (300 s), that lag and one missed poll: 900. At 300 (the old default)
    /// the lane answered "oracle is stale" for part of every cycle.
    #[arg(long, env = "MANA_PRICE_MAX_STALENESS_SECS", default_value_t = DEFAULT_MANA_PRICE_MAX_STALENESS_SECS)]
    pub mana_price_max_staleness_secs: i64,

    /// The oldest round of a marketplace's MANA/USD feed a credit for a
    /// USD-pegged trade is sized at; the marketplace's own tolerance applies
    /// too, and the stricter wins. Past it the authorization is refused (503).
    /// It also bounds the Shop's own rate (`shop::mana::feed_rate`): the
    /// catalog, item, import and credit prices show the settlement chain's
    /// feed while its last good round is younger than this, then answer
    /// unavailable; a purchase quote is cut at the marketplace's tolerance.
    #[arg(
        long,
        env = "CREDITS_USD_PEGGED_FEED_MAX_AGE_SECS",
        default_value_t = 3600
    )]
    pub credits_usd_pegged_feed_max_age_secs: u64,

    /// The UTC hour from which the credits daily summary reports yesterday,
    /// 0 to 23 (upstream SHOP_DAILY_SUMMARY_HOUR_UTC).
    #[arg(long, env = "CREDITS_DAILY_SUMMARY_HOUR_UTC", default_value_t = 9)]
    pub credits_daily_summary_hour_utc: u32,

    /// The charge basis the credits quote prices: primary (the legacy
    /// secondary | auto run as primary: credits pay for CollectionStore mints
    /// only, SHOP.md).
    #[arg(long, env = "CHECKOUT_FULFILLMENT_MODE", default_value = "primary")]
    pub checkout_fulfillment_mode: String,

    /// The interval of the credits maintenance tick (authorization expiry, captcha cleanup) and
    /// of the settlement job.
    #[arg(long, env = "CHECKOUT_WORKER_INTERVAL_SECS", default_value_t = 30)]
    pub checkout_worker_interval_secs: u64,

    /// The mock card purchase and top-up routes (development).
    #[arg(long, env = "CREDITS_MOCK_CARD", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_mock_card: bool,

    /// The treasury signer of POST /credits/authorize (or `_FILE`; the old CREDITS_SIGNER_PRIVATE_KEY).
    #[arg(long, env = "CREDITS_SIGNER_KEY", hide_env_values = true)]
    pub credits_signer_key: Option<String>,

    #[arg(long, env = "CREDITS_MANAGER_CONTRACT")]
    pub credits_manager_contract: Option<String>,

    #[arg(long, env = "CREDITS_ONCHAIN_AUTHORIZE_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_onchain_authorize_enabled: bool,

    /// How long a signed credit stays spendable, in seconds (upstream USD_CREDIT_TTL_SECONDS).
    #[arg(long, env = "CREDITS_TTL_SECONDS", default_value_t = 300)]
    pub credits_ttl_seconds: u64,

    /// How long a publication credit stays spendable, in seconds; its co-signed createCollection call may not outlive it.
    #[arg(long, env = "CREDITS_PUBLICATION_TTL_SECONDS", default_value_t = 1800)]
    pub credits_publication_ttl_seconds: u64,

    /// The signed value over the group's quoted MANA need, in percent, 100..=150 (upstream USD_CREDIT_CAP_HEADROOM_PCT).
    #[arg(long, env = "CREDITS_CAP_HEADROOM_PCT", default_value_t = 100)]
    pub credits_cap_headroom_pct: u32,

    /// The oracle buffer inside the credit sizing, in basis points, at most 1000 (upstream USD_CREDIT_BUFFER_BPS).
    #[arg(long, env = "CREDITS_ORACLE_BUFFER_BPS", default_value_t = 200)]
    pub credits_oracle_buffer_bps: u32,

    /// The CREDITS_REVOKER_ROLE signer of revokeCredits (`_FILE` only); unset, revocations queue in credits.revocations.
    #[arg(long, env = "CREDITS_REVOKER_KEY", hide_env_values = true)]
    pub credits_revoker_key: Option<String>,

    /// The EXTERNAL_CALL_SIGNER_ROLE signer of the createCollection call a publication credit pays for (`_FILE` only); unset, the publication authorization answers 503.
    #[arg(long, env = "CREDITS_EXTERNAL_CALL_SIGNER_KEY", hide_env_values = true)]
    pub credits_external_call_signer_key: Option<String>,

    /// The Ethereum address a NAME route sends its leftovers to, and the bridged value when the registration fails; unset, `/v1/names/credit-route` answers 503.
    #[arg(long, env = "CREDITS_NAME_ROUTE_RECOVERY")]
    pub credits_name_route_recovery: Option<String>,

    /// The Across API that quotes a NAME route (upstream ACROSS_API_URL); empty (the default outside the mirror posture), NAME routes are off.
    #[arg(long, env = "CREDITS_NAME_ROUTE_ACROSS_API_URL", default_value = "")]
    pub credits_name_route_across_api_url: String,

    /// The 2-byte Across integrator id a NAME route's quote carries (upstream ACROSS_INTEGRATOR_ID).
    #[arg(
        long,
        env = "CREDITS_NAME_ROUTE_ACROSS_INTEGRATOR_ID",
        default_value = "0xdc1d"
    )]
    pub credits_name_route_across_integrator_id: String,

    /// The most MANA over the NAME price a route may take from the executor, below the NAME price (upstream's buffer cap).
    #[arg(
        long,
        env = "CREDITS_NAME_ROUTE_MAX_OVERHEAD_MANA",
        default_value_t = 40
    )]
    pub credits_name_route_max_overhead_mana: u32,

    /// How far below the NAME price at the MANA/USD feed a route's deposit may be, in basis points.
    #[arg(
        long,
        env = "CREDITS_NAME_ROUTE_RATE_TOLERANCE_BPS",
        default_value_t = 1000
    )]
    pub credits_name_route_rate_tolerance_bps: u32,

    /// A closed trial of on-chain credits: only CREDITS_TRIAL_BUYERS get new credit
    /// authorizations, the MANA top-up routes refuse, and the node refuses to start with a card
    /// rail, a mock card, a relay fallback, an uncapped relay or no revoker. The relay's writes
    /// then open with OPS_WRITES_ENABLED, the credits switch, instead of DATA_WRITES_ENABLED.
    #[arg(long, env = "CREDITS_TRIAL_MODE", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_trial_mode: bool,

    /// The trial's buyers, comma-separated addresses (or `_FILE`): the root signer of a request's
    /// auth chain must be one of them. Empty or unset under CREDITS_TRIAL_MODE: no new credit is
    /// authorized.
    #[arg(long, env = "CREDITS_TRIAL_BUYERS", hide_env_values = true)]
    pub credits_trial_buyers: Option<String>,

    /// Under CREDITS_TRIAL_MODE, the relay pays gas for every wallet's meta-transactions instead
    /// of CREDITS_TRIAL_BUYERS' alone. New credits still go to those buyers only, and the relay
    /// keeps its own capped signer and the per-address daily quota. Ignored outside a trial.
    #[arg(long, env = "CREDITS_TRIAL_RELAY_ALL_WALLETS", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_trial_relay_all_wallets: bool,

    /// The Shop's page a paid pack order returns to, with `order=<id>` appended.
    /// Empty: the Stripe Checkout order flow answers 503.
    #[arg(long, env = "CREDITS_CHECKOUT_SUCCESS_URL", default_value = "")]
    pub credits_checkout_success_url: String,

    /// The Shop's page an abandoned pack order lands on, with
    /// `order=<id>&canceled=1`: Stripe sends the buyer to the order's
    /// cancel-return under `PUBLIC_URL` first, or straight here without one.
    #[arg(long, env = "CREDITS_CHECKOUT_CANCEL_URL", default_value = "")]
    pub credits_checkout_cancel_url: String,

    // The shop-server fold (src/shop/{outfits,subscriptions,treasury}).
    /// A local override of the outfit authoring allowlist (comma or newline separated wallets, the signed-fetch signer compared lowercase); blank reads the `dapps-shop-outfit-creators` flag variant per request, and a set value with no valid wallet lets no one author.
    #[arg(long, env = "SHOP_OUTFIT_CREATORS", default_value = "")]
    pub shop_outfit_creators: String,

    /// The Shop's page base the availability alert deep-links (the item page and the opt-out page).
    #[arg(
        long,
        env = "SHOP_BASE_URL",
        default_value = "https://decentraland.org/shop"
    )]
    pub shop_base_url: String,

    /// Credits' feature service; empty uses explicit node overrides only.
    #[arg(long, env = "CREDITS_FEATURE_FLAGS_URL", default_value = "")]
    pub credits_feature_flags_url: String,
    /// Credits' own Referer context, normalized with https when no scheme is supplied.
    #[arg(long, env = "CREDITS_SERVER_URL", default_value = "")]
    pub credits_server_url: String,
    #[arg(long, env = "CREDITS_FEATURE_FLAGS_REFRESH_SECS", default_value_t = 60)]
    pub credits_feature_flags_refresh_secs: u64,

    /// The feature-flags service the Shop reads decentraland.org's `dapps` rollout flags from (as sites'
    /// `FEATURE_FLAGS_URL`); empty reads only this node's local overrides (`explore_api.feature_flags_local`).
    #[arg(long, env = "SHOP_FEATURE_FLAGS_URL", default_value = "")]
    pub shop_feature_flags_url: String,

    /// The site the flags are asked for: the service answers by Referer (as sites' `FEATURE_FLAGS_ORIGIN`).
    /// The mirror posture asks as decentraland.org; empty asks as the origin of `SHOP_BASE_URL`.
    #[arg(long, env = "SHOP_FEATURE_FLAGS_ORIGIN", default_value = "")]
    pub shop_feature_flags_origin: String,

    #[arg(long, env = "SHOP_FEATURE_FLAGS_REFRESH_SECS", default_value_t = 60)]
    pub shop_feature_flags_refresh_secs: u64,

    /// The cadence of the Shop's email outboxes: the availability alerts and the purchase receipts.
    #[arg(long, env = "SHOP_NOTIFY_DELIVERY_INTERVAL_SECS", default_value_t = 30)]
    pub shop_notify_delivery_interval_secs: u64,

    /// Fleet-wide policy for availability alerts. Set on every replica to record due alerts as
    /// skipped. By default they stay queued until a replica with mail credentials can send them.
    #[arg(long, env = "SHOP_NOTIFY_SKIP_DELIVERY", default_value_t = false, action = clap::ArgAction::Set)]
    pub shop_notify_skip_delivery: bool,

    /// Credits grant and purchase receipt images. Empty uses PUBLIC_URL/notifications/assets/email.
    #[arg(long, env = "SHOP_EMAIL_ASSETS_URL", default_value = "")]
    pub shop_email_assets_url: String,

    /// How often the watcher compares the waited-for items against the items mirror.
    #[arg(long, env = "SHOP_NOTIFY_WATCH_INTERVAL_SECS", default_value_t = 60)]
    pub shop_notify_watch_interval_secs: u64,

    /// Where a checkout the builder opened returns (both set, or the Shop pair).
    #[arg(long, env = "CREDITS_CHECKOUT_SUCCESS_URL_BUILDER")]
    pub credits_checkout_success_url_builder: Option<String>,

    #[arg(long, env = "CREDITS_CHECKOUT_CANCEL_URL_BUILDER")]
    pub credits_checkout_cancel_url_builder: Option<String>,

    /// The most new studio budget (deposits and upward adjustments, every
    /// studio together) one UTC day may add, in USD cents (credits-server's
    /// `DAILY_STUDIO_DEPOSIT_LIMIT_CENTS`). Unset or negative refuses new
    /// budget.
    #[arg(
        long,
        env = "CREDITS_DAILY_STUDIO_DEPOSIT_LIMIT_CENTS",
        allow_negative_numbers = true
    )]
    pub credits_daily_studio_deposit_limit_cents: Option<i64>,

    /// The most one studio grant may give, in USD cents (credits-server's
    /// `STUDIO_GRANT_MAX_CENTS`). Unset or negative refuses studio grants.
    #[arg(
        long,
        env = "CREDITS_STUDIO_GRANT_MAX_CENTS",
        allow_negative_numbers = true
    )]
    pub credits_studio_grant_max_cents: Option<i64>,

    /// Scene reward programs pay new rewards to the players a scene's
    /// authoritative server names; receipts already paid are answered either way.
    #[arg(long, env = "CREDITS_SCENE_REWARDS_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_scene_rewards_enabled: bool,

    /// Attach the CreditUsed index (credits.usages, over RPC_ENDPOINT_POLYGON
    /// and CREDITS_MANAGER_CONTRACT); POST /credits/authorize mints only while it is ready.
    #[arg(long, env = "CREDITS_USAGE_INDEX_ENABLED", default_value_t = false, action = clap::ArgAction::Set)]
    pub credits_usage_index_enabled: bool,

    /// The first block a full replay reads; unset, the chain's known start (137: 70459461, 80002: 20612932).
    #[arg(long, env = "CREDITS_USAGE_START_BLOCK")]
    pub credits_usage_start_block: Option<u64>,

    /// MANA top-ups mined before this block are refused; unset, any block.
    #[arg(long, env = "CREDITS_TOPUP_START_BLOCK")]
    pub credits_topup_start_block: Option<u64>,

    /// Blocks a MANA top-up transfer needs on top of it before it is credited.
    #[arg(long, env = "CREDITS_TOPUP_MIN_CONFIRMATIONS", default_value_t = 64)]
    pub credits_topup_min_confirmations: u64,

    #[arg(long, env = "CREDITS_USAGE_INDEX_INTERVAL_SECS", default_value_t = 30)]
    pub credits_usage_index_interval_secs: u64,

    /// eth_getLogs requests one pass may make before it yields with its cursor persisted.
    #[arg(
        long,
        env = "CREDITS_USAGE_INDEX_REQUESTS_PER_PASS",
        default_value_t = 50
    )]
    pub credits_usage_index_requests_per_pass: usize,

    /// Rewind the index durably once at the first pass (the start block for a full repair).
    #[arg(long, env = "CREDITS_USAGE_REPLAY_FROM_BLOCK")]
    pub credits_usage_replay_from_block: Option<u64>,

    /// Index no further (a development bound; an index held short is never published).
    #[arg(long, env = "CREDITS_USAGE_STOP_BLOCK")]
    pub credits_usage_stop_block: Option<u64>,

    /// Walk the Rentals contract's logs on Ethereum (shop.rental_event, over TRADE_RPC_URLS 1=
    /// or, on mainnet, ETH_RPC_URL): listing status sync and the rental notifications.
    /// Unset: on whenever that endpoint is configured; `false` turns it off.
    #[arg(long, env = "SHOP_RENTALS_INDEX_ENABLED", action = clap::ArgAction::Set)]
    pub shop_rentals_index_enabled: Option<bool>,
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    fn parse(args: &[&str]) -> Result<Config, clap::Error> {
        Config::parse_for_tests(args)
    }

    #[test]
    fn data_plane_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let cli = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        let c = cli;
        assert!(
            !c.marketplace.marketplace_mirrors_enabled
                && c.marketplace.trade_rpc_urls.is_none()
                && c.marketplace.market_admin_token.is_none()
        );
        assert_eq!(
            (
                c.marketplace.marketplace_mirror_interval_secs,
                c.marketplace.marketplace_mirror_pages_per_tick,
                c.marketplace.marketplace_catalog_cache_ttl_secs
            ),
            (300, 50, 30)
        );
        assert_eq!(
            (
                c.economy.min_sale_value_in_wei.as_str(),
                c.economy.max_transactions_per_day
            ),
            ("1000000000000000000", 10)
        );
        assert!(
            c.economy.contract_addresses_url.is_none()
                && c.economy.rpc_endpoint_polygon.is_none()
                && c.economy.max_gas_price_allowed_in_wei.is_none()
        );
        assert_eq!(
            (
                c.economy.contract_addresses_chain_key.as_str(),
                c.economy.collections_chain_id,
                c.economy.collections_fetch_interval_ms,
                c.economy.max_gas_limit
            ),
            ("matic", 137, 3_600_000, 1_500_000)
        );
        assert!(
            c.economy.oz_relayer_url.is_none()
                && c.economy.oz_relayer_id.is_none()
                && c.economy.oz_relayer_api_key.is_none()
        );
        assert_eq!(
            (
                c.economy.oz_relayer_speed.as_str(),
                c.economy.oz_max_status_checks,
                c.economy.oz_sleep_time_between_checks_ms
            ),
            ("fast", 150, 800)
        );
        assert!(
            !c.economy.meta_tx_broadcast_enabled
                && c.economy.relayer_private_key.is_none()
                && c.economy.transactions_upstream_url.is_none()
        );
        assert_eq!(c.economy.transactions_upstream_timeout_ms, 30_000);
        assert!(
            c.economy.catalyrst_economy_admin_token.is_none()
                && c.economy.names_max_price_wei.is_none()
        );
        assert_eq!(
            (
                c.economy.names_chain_id,
                c.economy.receipt_poll_interval_ms,
                c.economy.receipt_timeout_ms,
                c.economy.broker_reconcile_interval_ms
            ),
            (1, 3_000, 180_000, 60_000)
        );
        assert!(
            c.economy.names_signer_enabled,
            "the NAMEs chain signer is on unless turned off"
        );
        assert!(
            !c.shop.credits_trial_relay_all_wallets,
            "a trial relays for its buyers alone unless told otherwise"
        );
        assert!(c.economy.mana_usd_aggregator_address.is_none());
        assert_eq!(
            (
                c.economy.usd_pegged_oracle_max_age_secs,
                c.economy.usd_pegged_slippage_bps
            ),
            (60, 100)
        );
        assert!(
            !c.marketplace.marketplace_nft_index_enabled
                && !c.marketplace.marketplace_trade_events_index_enabled
                && !c.marketplace.marketplace_sales_index_enabled
                && !c.marketplace.marketplace_third_party_registry_index_enabled
                && !c.marketplace.marketplace_collections_index_enabled,
            "the chain indexes are opt-in"
        );
        assert!(
            c.marketplace.marketplace_committee_index_enabled,
            "the committee index is on unless turned off: the builder reads the curation committee from it alone"
        );
        assert_eq!(
            (
                c.marketplace.marketplace_index_interval_secs,
                c.marketplace.marketplace_index_requests_per_pass,
                c.marketplace.marketplace_index_window_blocks,
                c.marketplace.marketplace_index_address_chunk,
                c.marketplace.marketplace_executions_track_interval_secs
            ),
            (5, 100, 10_000, 1_000, 5)
        );
        assert!(
            c.marketplace
                .marketplace_index_start_block_ethereum
                .is_none()
                && c.marketplace.marketplace_index_start_block_matic.is_none()
        );
        assert!(
            c.marketplace
                .marketplace_index_stop_block_ethereum
                .is_none()
                && c.marketplace.marketplace_index_stop_block_matic.is_none()
        );
        assert_eq!(
            (
                c.marketplace.marketplace_index_chain_id_ethereum,
                c.marketplace.marketplace_index_chain_id_matic
            ),
            (None, None)
        );
        assert_eq!(
            (
                c.marketplace.marketplace_neighbours_interval_secs,
                c.marketplace.marketplace_coupon_refresh_interval_secs
            ),
            (86_400, 300)
        );

        let cli = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--data-writes-enabled",
            "true",
            "--marketplace-mirrors-enabled",
            "true",
            "--price-poll-enabled",
            "true",
            "--land-authz-index-enabled",
            "true",
            "--land-authz-stop-block",
            "4950000",
            "--presence-retention-days",
            "30",
            "--trade-rpc-urls",
            "137=https://rpc.example/polygon",
        ])
        .unwrap();
        let c = cli;
        assert_eq!(
            c.marketplace.trade_rpc_urls.as_deref(),
            Some("137=https://rpc.example/polygon")
        );
    }

    #[test]
    fn ops_defaults_are_the_old_binaries_values_and_writes_are_off() {
        let c = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert!(
            c.shop.catalyrst_credits_admin_token.is_none()
                && c.shop.credits_captcha_secret.is_none()
                && c.shop.stripe_secret_key.is_none()
                && c.shop.stripe_webhook_secret.is_none()
        );
        assert_eq!(
            (
                c.shop.credits_captcha_verify_url.as_str(),
                c.shop.stripe_api_base.as_str(),
                c.shop.credits_currency.as_str()
            ),
            (
                "https://hcaptcha.com/siteverify",
                "https://api.stripe.com",
                "usd"
            )
        );
        // two defaults moved on purpose: 300 s staled the lane for part of every poll cycle;
        // "secondary" was the forbidden fulfilment (credits buying resale listings, SHOP.md)
        assert_eq!(
            (
                c.shop.marketplace_markup_bps,
                c.shop.mana_price_max_staleness_secs,
                c.shop.checkout_fulfillment_mode.as_str()
            ),
            (2500, 900, "primary")
        );
        assert_eq!(
            c.shop.checkout_fulfillment_mode,
            crate::config::DEFAULT_CHECKOUT_FULFILLMENT_MODE
        );
        assert!(!c.shop.credits_mock_card && !c.shop.credits_onchain_authorize_enabled);
        assert_eq!(c.shop.checkout_worker_interval_secs, 30);
        assert!(c.shop.credits_signer_key.is_none() && c.shop.credits_manager_contract.is_none());
        assert!(
            c.shop.credits_checkout_success_url.is_empty()
                && c.shop.credits_checkout_cancel_url.is_empty()
        );
        assert_eq!(
            c.shop.shop_rentals_index_enabled, None,
            "the rentals index follows the chain-1 endpoint unless set"
        );
        let off = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--shop-rentals-index-enabled",
            "false",
        ])
        .unwrap();
        assert_eq!(off.shop.shop_rentals_index_enabled, Some(false));
        assert!(
            !c.shop.credits_usage_index_enabled
                && c.shop.credits_usage_start_block.is_none()
                && c.shop.credits_usage_replay_from_block.is_none()
        );
        assert_eq!(
            (
                c.shop.credits_usage_index_interval_secs,
                c.shop.credits_usage_index_requests_per_pass
            ),
            (30, 50)
        );
    }

    #[test]
    fn the_credit_cap_adds_no_headroom_by_default_and_keeps_an_explicit_one() {
        let c = parse(&["x", "--database-url", "postgres:///catalyst"]).unwrap();
        assert_eq!(
            (
                c.shop.credits_cap_headroom_pct,
                c.shop.credits_oracle_buffer_bps
            ),
            (100, 200)
        );
        let c = parse(&[
            "x",
            "--database-url",
            "postgres:///catalyst",
            "--credits-cap-headroom-pct",
            "150",
        ])
        .unwrap();
        assert_eq!(c.shop.credits_cap_headroom_pct, 150);
    }
}
