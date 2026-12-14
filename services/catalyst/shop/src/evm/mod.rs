//! Economy: the meta-transaction relay and NAME custody (the old
//! `catalyrst-economy`) over the ONE pool (`schemas/31_economy.sql`), the
//! ONE client (`crate::http::Outbound` for the OZ relayer, the upstream
//! forward, the JSON-RPC endpoints and the contract-addresses JSON, every
//! call through the SSRF guard) and `jobs::spawn_periodic` for the broker
//! reconciler. The MANA spot archive
//! (`economy.price_snapshots`, the old `catalyrst-price`) shares the schema
//! but is not part of this module yet.
//!
//! Where each route reads:
//! - `POST /v1/transactions`: local, the old policy unchanged: the audited
//!   EIP-712 domain table, the selector allowlist, the contract allowlist
//!   (`CONTRACT_ADDRESSES_URL` JSON ∪ `shop.collections`, the mirror
//!   that replaces the crate's one `squid.collection` read; while the
//!   mirror has no complete pass, or the collections index owns the network
//!   and cannot authorize a read, an address outside the JSON is a 503,
//!   never "not a collection"), `MIN_SALE_VALUE_IN_WEI`,
//!   `MAX_GAS_PRICE_ALLOWED_IN_WEI`, the caller's simulation, the per-day
//!   quota reserved in `economy.transactions` under a per-user advisory lock
//!   with the request's clock bound. v2 never signs a user's transaction;
//!   the relayer key (`RELAYER_PRIVATE_KEY_FILE`), the OZ credentials and
//!   the admin bearer come from `*_FILE` or the unit's EnvironmentFile and
//!   are never logged or stored. Broadcast by the OZ relayer, the direct
//!   signer (the key signs an EIP-1559 transaction locally and the raw bytes
//!   go out as `eth_sendRawTransaction` through the shared client) or the
//!   upstream forward, in that order under the Auto preference.
//! - `GET /v1/transactions/{address}`: local.
//! - `GET /v1/contracts/{address}`: `shop.collections` ∪ the
//!   whitelist cache; the unavailable envelope (`marketplace::unavailable`)
//!   while the collections mirror has no complete pass on the relay's
//!   network (`Source::CollectionsMirror`), or the collections index owns it
//!   and cannot authorize a read (`Source::CollectionsIndex`).
//! - `/v1/payments/{config,nonce,balance,verify}`: config and JSON-RPC
//!   readers over `RPC_ENDPOINT_POLYGON` (no table); `verify` stays open
//!   under the write gate.
//! - `/v1/admin/relayer{,/toggle,/signer}`: `shop.relayer_control`; edits
//!   commit with `ops.admin_audit`. The economy bearer is required even while
//!   DATA/OPS writes are disabled. This emergency exemption affects every
//!   replica sharing the database.
//! - `/v1/broker/names/*`, other `/v1/admin/*`: local ledgers
//!   (`broker_purchases`, `name_transfers`, claimed by idempotency key
//!   before any broadcast) + chain, behind the admin bearer
//!   (`CATALYRST_ECONOMY_ADMIN_TOKEN`; the old loopback exemption is gone
//!   with the per-service listener) and the write gate.
//! - `broker-reconcile` job: the two NAME ledgers' unsettled rows -> receipts.
//! - `relayer-accounts` job (every process): the OZ relayer's account list,
//!   which `POST /v1/transactions` refuses as the user.
//!
//! Every write is local authority behind `DATA_WRITES_ENABLED`
//! (`crate::shared::writes::DataWrites`, the social switch's twin): off, every
//! non-GET route except `/v1/payments/verify` and the authenticated emergency
//! relayer controls answers the 503 envelope.

pub mod abi;
pub mod admin;
pub mod chain;
pub mod contracts;
pub mod contracts_addrs;
mod creator_gas;
pub mod eip712;
pub mod errors;
pub mod handlers;
pub mod meta_tx;
pub mod metrics;
pub mod oracle;
pub mod relayer;
mod request_limit;
pub mod rpc;
pub mod signer;
pub mod transaction;
pub mod transfer_shortfall;
pub mod upstream;

#[cfg(test)]
pub(crate) mod fake_chain;

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "test support"
)]
#[cfg(test)]
mod tests;

#[cfg(test)]
mod stored_nonce_tests;

use std::sync::Arc;
use std::time::Duration;

use crate::shared::routing::{get, post};
use alloy_primitives::{Address, U256};
use axum::Router;
use chrono::NaiveDateTime;
use sqlx::PgPool;

use crate::http::Outbound;
use crate::shared::writes::DataWrites;

use admin::RelayerControl;
use chain::{ChainComponent, DEFAULT_RPC_TIMEOUT};
use contracts::ContractsComponent;
use relayer::Relayer;
use signer::DirectSigner;
use transaction::TransactionComponent;
use upstream::UpstreamForwarder;

/// The schema every economy statement qualifies its tables with.
pub const SCHEMA: &str = "economy";

/// The relay's per-user quota window, as the old transactions-server counted it.
pub const QUOTA_WINDOW_SECS: i64 = 24 * 60 * 60;

/// `RATE_LIMIT_MAX_REQUESTS`'s default: relay requests per client in one window.
const DEFAULT_RATE_LIMIT_MAX_REQUESTS: std::num::NonZeroU32 =
    std::num::NonZeroU32::new(30).unwrap();

/// The request clock every statement binds (UTC, `timestamp without time zone`).
pub fn now() -> NaiveDateTime {
    let now = chrono::Utc::now().naive_utc();
    #[cfg(test)]
    let now = now + chrono::Duration::seconds(REPLICA_CLOCK_SKEW_SECS.with(std::cell::Cell::get));
    now
}

#[cfg(test)]
thread_local! {
    /// Test-only skew of [`now`] on the current thread, as a replica whose
    /// clock runs ahead of the database's would read it. A `#[tokio::test]`
    /// runs its handlers on its own thread, so other tests never see it.
    pub(crate) static REPLICA_CLOCK_SKEW_SECS: std::cell::Cell<i64> =
        const { std::cell::Cell::new(0) };
}

/// [`Settings::relay_send_ceiling`]'s room for the reads and the quota reservation around a
/// send (the relayer-list wait, the nonce and signature checks, the RPC's own timeouts).
pub const RELAY_SEND_MARGIN: Duration = Duration::from_secs(60);

/// The old crate's env table, filled by `main.rs` from `Config` (the secrets
/// through `<NAME>_FILE`). No `Debug`: three fields are credentials.
#[derive(Clone)]
pub struct Settings {
    /// `MIN_SALE_VALUE_IN_WEI` (1 MANA): the floor on the store/marketplace/bid sale price.
    pub min_sale_value_in_wei: String,
    /// `MAX_TRANSACTIONS_PER_DAY` (10): the per-address relay quota.
    pub max_transactions_per_day: i64,
    /// `MAX_RELAYED_TRANSACTIONS_PER_DAY` (20,000): free (non-sale, non-credits) calls relayed per day across every address; 0 is no limit.
    pub max_relayed_transactions_per_day: i64,
    /// `CONTRACT_ADDRESSES_URL`: the dApps' contract-addresses JSON; unset, the copy this node
    /// serves (`contracts::ADDRESSES_JSON`). Either way the collections mirror admits too.
    pub contract_addresses_url: Option<String>,
    /// `CONTRACT_ADDRESSES_CHAIN_KEY` (matic): the key inside that JSON.
    pub contract_addresses_chain_key: String,
    /// `COLLECTIONS_CHAIN_ID` (137): the collections chain the relay targets.
    pub collections_chain_id: u64,
    /// `COLLECTIONS_FETCH_INTERVAL_MS` (3600000): the whitelist cache TTL.
    pub collections_fetch_interval: Duration,
    /// `RPC_ENDPOINT_POLYGON`: the collections chain's JSON-RPC (the old `RPC_URL`).
    pub polygon_rpc_url: Option<String>,
    /// `MAX_GAS_PRICE_ALLOWED_IN_WEI`: the gas-price ceiling when the live flag is absent or disabled.
    pub max_gas_price_allowed_in_wei: Option<u128>,
    /// `HTTP_TRUSTED_PROXY_CIDRS`: proxies allowed to supply the client address for the relay's burst limit.
    pub trusted_proxy_cidrs: Vec<ipnet::IpNet>,
    /// `RATE_LIMIT_MAX_REQUESTS` (30): relay requests per client in one window.
    pub rate_limit_max_requests: std::num::NonZeroU32,
    /// `RATE_LIMIT_WINDOW_MS` (60000): the relay's fixed per-client window.
    pub rate_limit_window: Duration,
    /// `MAX_GAS_LIMIT` (1500000): the direct signer's gas cap; 0 disables it.
    pub max_gas_limit: u64,
    /// `RELAYER_MAX_FEE_PER_GAS_WEI`: the highest fee per gas the relay's collections-chain
    /// signer signs (EIP-1559 `max_fee_per_gas`, a legacy `gas_price`); unset, no cap. The NAMEs
    /// chain signer and the credits revoker keep their own fees.
    pub relayer_max_fee_per_gas_wei: Option<u128>,
    /// `CREDITS_TRIAL_MODE` (false): the relay broadcasts through its own direct signer
    /// only, capped, on the collections chain alone (see [`Economy::new`]).
    pub trial_mode: bool,
    /// `CREDITS_TRIAL_BUYERS` under `CREDITS_TRIAL_MODE`: the only wallets whose signed
    /// meta-transactions the relay accepts (`TransactionComponent::check_data`), so the trial's
    /// funded relayer pays gas for its buyers alone, unless [`Self::trial_relay_all_wallets`].
    /// `None` outside a trial.
    pub trial_buyers: Option<crate::credits::trial::TrialBuyers>,
    /// `CREDITS_TRIAL_RELAY_ALL_WALLETS` (false): under `CREDITS_TRIAL_MODE`, the relay accepts
    /// every wallet's meta-transactions, not only the buyers'. It changes nothing else: the
    /// credits lane keeps its own copy of the buyers, and the trial's one capped route and the
    /// per-address quota stay. Ignored outside a trial.
    pub trial_relay_all_wallets: bool,
    /// `OZ_RELAYER_URL`, `OZ_RELAYER_ID`, `OZ_RELAYER_API_KEY` (`_FILE`): the OZ Defender relayer, active with all three.
    pub oz_relayer_url: Option<String>,
    pub oz_relayer_id: Option<String>,
    pub oz_relayer_api_key: Option<String>,
    /// `OZ_RELAYER_SPEED` (fast), `OZ_MAX_STATUS_CHECKS` (150), `OZ_SLEEP_TIME_BETWEEN_CHECKS_MS` (800).
    pub oz_relayer_speed: String,
    pub oz_max_status_checks: u32,
    pub oz_sleep_between_checks: Duration,
    /// How long a relay waits for the first read of the OZ relayer accounts (5s; not read from
    /// the environment).
    pub oz_accounts_first_wait: Duration,
    /// `META_TX_BROADCAST_ENABLED` (false): arms the direct signers.
    pub meta_tx_broadcast_enabled: bool,
    /// `RELAYER_PRIVATE_KEY` via `RELAYER_PRIVATE_KEY_FILE`: the relayer EOA's key.
    pub relayer_private_key: Option<String>,
    /// `TRANSACTIONS_UPSTREAM_URL`, `TRANSACTIONS_UPSTREAM_TIMEOUT_MS` (30000): the forward fallback
    /// of a testnet relay; a Polygon mainnet relay refuses to start with it ([`Settings::validate`]).
    pub transactions_upstream_url: Option<String>,
    pub transactions_upstream_timeout: Duration,
    /// `CATALYRST_ECONOMY_ADMIN_TOKEN` (`_FILE`): the bearer of the money routes; unset refuses them.
    pub admin_token: Option<String>,
    /// `NAMES_CHAIN_ID` (1), `ETH_RPC_URL` (`Config::eth_rpc_url()`), `NAMES_MAX_PRICE_WEI`.
    pub names_chain_id: u64,
    pub eth_rpc_url: Option<String>,
    /// `NAMES_SIGNER_ENABLED` (true): whether the relayer key also signs on the NAMEs chain.
    /// False keeps `ETH_RPC_URL` for its readers and builds no NAMEs chain signer.
    pub names_signer_enabled: bool,
    pub names_max_price_wei: Option<U256>,
    /// `RECEIPT_POLL_INTERVAL_MS` (3000), `RECEIPT_TIMEOUT_MS` (180000), `BROKER_RECONCILE_INTERVAL_MS` (60000).
    pub receipt_poll_interval: Duration,
    pub receipt_timeout: Duration,
    pub broker_reconcile_interval: Duration,
    /// `MANA_USD_AGGREGATOR_ADDRESS`, `USD_PEGGED_ORACLE_MAX_AGE_SECS` (60), `USD_PEGGED_SLIPPAGE_BPS` (100).
    pub mana_usd_aggregator: Address,
    pub usd_pegged_oracle_max_age_secs: u64,
    pub usd_pegged_slippage_bps: u64,
    /// `DATA_WRITES_ENABLED` (false): the write gate.
    pub data_writes_enabled: bool,
    /// `OPS_WRITES_ENABLED` (false): the relay's write gate under `CREDITS_TRIAL_MODE`
    /// ([`router`]), in place of `DATA_WRITES_ENABLED`.
    pub ops_writes_enabled: bool,
}

impl Settings {
    /// The old crate's defaults; `main.rs` overrides from `Config`.
    pub fn defaults() -> Self {
        Self {
            min_sale_value_in_wei: "1000000000000000000".to_string(),
            max_transactions_per_day: 10,
            max_relayed_transactions_per_day: 20_000,
            contract_addresses_url: None,
            contract_addresses_chain_key: "matic".to_string(),
            collections_chain_id: 137,
            collections_fetch_interval: Duration::from_millis(3_600_000),
            polygon_rpc_url: None,
            max_gas_price_allowed_in_wei: None,
            trusted_proxy_cidrs: Vec::new(),
            rate_limit_max_requests: DEFAULT_RATE_LIMIT_MAX_REQUESTS,
            rate_limit_window: Duration::from_secs(60),
            max_gas_limit: 1_500_000,
            relayer_max_fee_per_gas_wei: None,
            trial_mode: false,
            trial_buyers: None,
            trial_relay_all_wallets: false,
            oz_relayer_url: None,
            oz_relayer_id: None,
            oz_relayer_api_key: None,
            oz_relayer_speed: "fast".to_string(),
            oz_max_status_checks: 150,
            oz_sleep_between_checks: Duration::from_millis(800),
            oz_accounts_first_wait: relayer::ACCOUNTS_FIRST_WAIT,
            meta_tx_broadcast_enabled: false,
            relayer_private_key: None,
            transactions_upstream_url: None,
            transactions_upstream_timeout: upstream::DEFAULT_UPSTREAM_TIMEOUT,
            admin_token: None,
            names_chain_id: 1,
            eth_rpc_url: None,
            names_signer_enabled: true,
            names_max_price_wei: None,
            receipt_poll_interval: Duration::from_millis(3_000),
            receipt_timeout: Duration::from_millis(180_000),
            broker_reconcile_interval: Duration::from_millis(60_000),
            mana_usd_aggregator: oracle::MANA_USD_AGGREGATOR_POLYGON,
            usd_pegged_oracle_max_age_secs: 60,
            usd_pegged_slippage_bps: 100,
            data_writes_enabled: false,
            ops_writes_enabled: false,
        }
    }

    pub fn for_tests() -> Self {
        Self {
            receipt_poll_interval: Duration::from_millis(20),
            receipt_timeout: Duration::from_millis(500),
            oz_max_status_checks: 3,
            oz_sleep_between_checks: Duration::from_millis(10),
            mana_usd_aggregator: Address::ZERO,
            data_writes_enabled: true,
            ops_writes_enabled: true,
            ..Self::defaults()
        }
    }

    /// Why `State::eth_signer` is absent, in the order `State::new` decides it: the startup log and
    /// the NAME routes' error name the setting to change.
    pub fn names_signer_absence(&self) -> &'static str {
        if self.trial_mode {
            "off in a credits trial (CREDITS_TRIAL_MODE), where the relayer key signs on the collections chain alone"
        } else if !self.names_signer_enabled {
            "off (NAMES_SIGNER_ENABLED=false)"
        } else {
            "not provisioned (set META_TX_BROADCAST_ENABLED=true with RELAYER_PRIVATE_KEY_FILE + ETH_RPC_URL)"
        }
    }

    fn has(o: &Option<String>) -> bool {
        o.as_deref().is_some_and(|s| !s.trim().is_empty())
    }

    pub fn has_relayer(&self) -> bool {
        Self::has(&self.oz_relayer_url)
            && Self::has(&self.oz_relayer_id)
            && Self::has(&self.oz_relayer_api_key)
    }

    pub fn has_rpc(&self) -> bool {
        Self::has(&self.polygon_rpc_url)
    }

    /// Under `CREDITS_TRIAL_MODE` the relay's one route is its own direct signer on the
    /// collections chain, capped in gas and in fee per gas: any OZ or upstream setting, even
    /// an incomplete one, is a second route and refuses the start, and so does a signer that
    /// would not be built or would run uncapped. Names variables, never values.
    pub fn refuse_an_open_trial_relay(&self) -> anyhow::Result<()> {
        let fallbacks: Vec<&str> = [
            ("OZ_RELAYER_URL", &self.oz_relayer_url),
            ("OZ_RELAYER_ID", &self.oz_relayer_id),
            ("OZ_RELAYER_API_KEY", &self.oz_relayer_api_key),
            ("TRANSACTIONS_UPSTREAM_URL", &self.transactions_upstream_url),
        ]
        .into_iter()
        .filter(|(_, value)| Self::has(value))
        .map(|(name, _)| name)
        .collect();
        if !fallbacks.is_empty() {
            anyhow::bail!(
                "CREDITS_TRIAL_MODE relays through its own signer only: unset {}",
                fallbacks.join(", ")
            );
        }
        if !(self.meta_tx_broadcast_enabled
            && Self::has(&self.relayer_private_key)
            && self.has_rpc())
        {
            anyhow::bail!(
                "CREDITS_TRIAL_MODE needs the direct signer: META_TX_BROADCAST_ENABLED=true, RELAYER_PRIVATE_KEY_FILE and RPC_ENDPOINT_POLYGON"
            );
        }
        if self.max_gas_limit == 0 {
            anyhow::bail!("CREDITS_TRIAL_MODE needs a positive MAX_GAS_LIMIT (0 is no cap)");
        }
        if !self.relayer_max_fee_per_gas_wei.is_some_and(|cap| cap > 0) {
            anyhow::bail!("CREDITS_TRIAL_MODE needs a positive RELAYER_MAX_FEE_PER_GAS_WEI");
        }
        if self.trial_buyers.is_none() {
            anyhow::bail!(
                "CREDITS_TRIAL_MODE needs the relay to know the trial's buyers (CREDITS_TRIAL_BUYERS)"
            );
        }
        // A relay for every wallet is bounded per address, and new addresses are free: only the
        // budget across addresses caps how many free calls it reserves in 24 hours (the relayer's
        // balance can still run out first).
        if self.trial_relay_all_wallets && self.max_relayed_transactions_per_day <= 0 {
            anyhow::bail!(
                "CREDITS_TRIAL_RELAY_ALL_WALLETS needs a positive MAX_RELAYED_TRANSACTIONS_PER_DAY (0 is no limit across wallets)"
            );
        }
        Ok(())
    }

    /// The wallets the relay serves alone: the trial's buyers, unless the trial relays for every
    /// wallet (`CREDITS_TRIAL_RELAY_ALL_WALLETS`). `None`: every wallet.
    pub fn relay_only_for(&self) -> Option<&crate::credits::trial::TrialBuyers> {
        self.trial_buyers
            .as_ref()
            .filter(|_| !self.trial_relay_all_wallets)
    }

    /// The longest a relay can be sending one call: the OZ relayer's status checks
    /// (`sleep × checks`) or the upstream forward's timeout, whichever is longer, after the
    /// first read of the relayer accounts, with [`RELAY_SEND_MARGIN`] for the reads and the
    /// reservation around the send. A direct signer answers once its transaction is sent,
    /// well within it. An approval request's claim still in flight past it is read as
    /// unknown: the session that took it is no longer sending.
    pub fn relay_send_ceiling(&self) -> Duration {
        self.oz_sleep_between_checks
            .saturating_mul(self.oz_max_status_checks)
            .max(self.transactions_upstream_timeout)
            .saturating_add(self.oz_accounts_first_wait)
            .saturating_add(RELAY_SEND_MARGIN)
    }

    pub fn has_direct_broadcast(&self) -> bool {
        self.meta_tx_broadcast_enabled && Self::has(&self.relayer_private_key) && self.has_rpc()
    }

    pub fn has_upstream_forward(&self) -> bool {
        Self::has(&self.transactions_upstream_url)
    }

    /// Locally-provisioned relayers win over the upstream forward: the
    /// upstream is the fallback broadcast path for nodes without real
    /// relayer creds.
    pub fn relay_mode(&self) -> &'static str {
        if self.has_relayer() {
            "oz"
        } else if self.has_direct_broadcast() {
            "direct"
        } else if self.has_upstream_forward() {
            "upstream"
        } else {
            "none"
        }
    }

    pub fn can_relay(&self) -> bool {
        self.relay_mode() != "none"
    }

    /// Every configured endpoint must be a publicly routable http(s) URL
    /// (the guard refuses anything else at send time too; this names the
    /// variable at startup instead of at the first relay). `ETH_RPC_URL`
    /// is checked by `Config::eth_rpc_url()` already. Values are never echoed.
    ///
    /// A relay on Polygon mainnet (`COLLECTIONS_CHAIN_ID=137`) signs with a
    /// relayer of its own or relays nothing: it refuses to start with
    /// `TRANSACTIONS_UPSTREAM_URL`, so it never depends on the upstream
    /// transactions API that is being retired. A testnet relay may still
    /// forward there (the testnet development profile does).
    pub fn validate(&self) -> anyhow::Result<()> {
        if crate::types::ChainId(self.collections_chain_id) == crate::types::ChainId::POLYGON
            && Self::has(&self.transactions_upstream_url)
        {
            anyhow::bail!(
                "TRANSACTIONS_UPSTREAM_URL is set on a Polygon mainnet relay (COLLECTIONS_CHAIN_ID=137), which does not forward to an upstream transactions API: unset it and provision a relayer, either OZ_RELAYER_URL, OZ_RELAYER_ID and OZ_RELAYER_API_KEY, or META_TX_BROADCAST_ENABLED=true with RELAYER_PRIVATE_KEY_FILE and RPC_ENDPOINT_POLYGON"
            );
        }
        for (var, value) in [
            ("RPC_ENDPOINT_POLYGON", &self.polygon_rpc_url),
            ("CONTRACT_ADDRESSES_URL", &self.contract_addresses_url),
            ("OZ_RELAYER_URL", &self.oz_relayer_url),
            ("TRANSACTIONS_UPSTREAM_URL", &self.transactions_upstream_url),
        ] {
            if let Some(url) = value.as_deref().map(str::trim).filter(|u| !u.is_empty())
                && !crate::http::is_safe_http_url(url)
            {
                anyhow::bail!("{var} is not a publicly routable http(s) URL");
            }
        }
        if self.meta_tx_broadcast_enabled && Self::has(&self.relayer_private_key) && !self.has_rpc()
        {
            anyhow::bail!(
                "META_TX_BROADCAST_ENABLED=true and RELAYER_PRIVATE_KEY set, but RPC_ENDPOINT_POLYGON is empty"
            );
        }
        if oracle::exceeds_onchain_stale_tolerance(self.usd_pegged_oracle_max_age_secs) {
            tracing::warn!(
                max_age_secs = self.usd_pegged_oracle_max_age_secs,
                onchain_tolerance_secs = oracle::ONCHAIN_MANA_USD_STALE_TOLERANCE_SECS,
                "USD_PEGGED_ORACLE_MAX_AGE_SECS is looser than the deployed marketplace manaUsdAggregatorTolerance; \
                 the chain refuses at execution what this bound accepts"
            );
        }
        Ok(())
    }
}

pub struct State {
    pub pool: PgPool,
    pub http: Outbound,
    pub settings: Settings,
    pub transaction: TransactionComponent,
    pub contracts: ContractsComponent,
    /// The NAMEs chain signer (Ethereum), when the key and `ETH_RPC_URL` are set.
    pub eth_signer: Option<Arc<DirectSigner>>,
    pub relayer_control: Arc<RelayerControl>,
    /// Shared by every relay mount: [`Settings::rate_limit_max_requests`] per
    /// fixed [`Settings::rate_limit_window`].
    request_limit: request_limit::RequestLimiter,
}

pub type SharedState = Arc<State>;

/// Starts this process's `relayer-accounts` job, which keeps the OZ relayer's account list (the
/// accounts a relay refuses as the user) current, so a relay request never waits for that read.
pub fn spawn_jobs(state: &SharedState, jobs: &crate::jobs::Jobs) {
    if !state.transaction.has_oz_relayer() {
        return;
    }
    let state = state.clone();
    jobs.spawn_periodic(
        "relayer-accounts",
        crate::jobs::PeriodicCfg::every(relayer::ACCOUNTS_RETRY),
        move |_ctx| {
            let state = state.clone();
            async move {
                state
                    .transaction
                    .refresh_relayer_accounts()
                    .await
                    .map_err(anyhow::Error::msg)
            }
        },
    );
}

impl State {
    /// Provisions the broadcast providers the settings describe (the old
    /// `build_state`, without the migrations: `schema.sql` owns the DDL).
    /// The log lines name the mode and the relayer address, never a URL or
    /// a key.
    pub fn new(pool: PgPool, http: Outbound, settings: Settings) -> anyhow::Result<Self> {
        if settings.trial_mode {
            settings.refuse_an_open_trial_relay()?;
            if settings.trial_relay_all_wallets {
                tracing::info!(
                    "economy: the trial relay pays gas for every wallet's meta-transactions (CREDITS_TRIAL_RELAY_ALL_WALLETS); new credits still go to CREDITS_TRIAL_BUYERS only"
                );
            }
        } else if settings.trial_relay_all_wallets {
            tracing::warn!(
                "economy: CREDITS_TRIAL_RELAY_ALL_WALLETS is set but CREDITS_TRIAL_MODE is false: ignored"
            );
        }
        let chain = settings
            .polygon_rpc_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|url| Arc::new(ChainComponent::new(http.clone(), url, DEFAULT_RPC_TIMEOUT)));
        let relayer = settings.has_relayer().then(|| {
            Relayer::new(
                http.clone(),
                settings.oz_relayer_url.as_deref().unwrap_or_default(),
                settings.oz_relayer_id.as_deref().unwrap_or_default(),
                settings.oz_relayer_api_key.as_deref().unwrap_or_default(),
                &settings.oz_relayer_speed,
                settings.oz_max_status_checks,
                settings.oz_sleep_between_checks,
            )
            .with_first_wait(settings.oz_accounts_first_wait)
        });
        let key = settings
            .relayer_private_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let build_signer = |chain: &Arc<ChainComponent>,
                            chain_id: u64,
                            max_fee_per_gas: Option<u128>|
         -> anyhow::Result<Arc<DirectSigner>> {
            Ok(Arc::new(
                DirectSigner::new(
                    chain.clone(),
                    key.expect("a key gates the signer"),
                    chain_id,
                    settings.max_gas_limit,
                    settings.receipt_poll_interval,
                    settings.receipt_timeout,
                )
                .map_err(anyhow::Error::msg)?
                .with_max_fee_per_gas(max_fee_per_gas)
                .with_nonce_lock(pool.clone()),
            ))
        };
        let signer = match (&chain, key, settings.meta_tx_broadcast_enabled) {
            (Some(chain), Some(_), true) => Some(build_signer(
                chain,
                settings.collections_chain_id,
                settings.relayer_max_fee_per_gas_wei,
            )?),
            (None, Some(_), true) => {
                anyhow::bail!(
                    "META_TX_BROADCAST_ENABLED=true and RELAYER_PRIVATE_KEY set, but RPC_ENDPOINT_POLYGON is empty"
                )
            }
            _ => None,
        };
        let upstream = settings
            .transactions_upstream_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .map(|url| {
                UpstreamForwarder::new(http.clone(), url, settings.transactions_upstream_timeout)
            });
        // A trial's relayer key signs on the collections chain alone: it is never reused as
        // the NAMEs chain signer, whose ETH_RPC_URL a mirror always sets. Nor is it with
        // NAMES_SIGNER_ENABLED=false (the testnet development profile, whose ETH_RPC_URL is
        // Sepolia's while NAMES_CHAIN_ID stays mainnet's).
        let eth_signer = match (
            settings
                .eth_rpc_url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty()),
            key,
            settings.meta_tx_broadcast_enabled,
        ) {
            _ if settings.trial_mode || !settings.names_signer_enabled => None,
            (Some(url), Some(_), true) => {
                let eth_chain =
                    Arc::new(ChainComponent::new(http.clone(), url, DEFAULT_RPC_TIMEOUT));
                Some(build_signer(&eth_chain, settings.names_chain_id, None)?)
            }
            _ => None,
        };
        match (&relayer, &signer, &upstream) {
            (Some(_), _, _) => tracing::info!(
                "economy: OZ relayer provisioned; meta-transaction broadcast via OZ Defender"
            ),
            (None, Some(s), _) => tracing::info!(
                relayer = %s.relayer_address(),
                chain_id = settings.collections_chain_id,
                "economy: direct JSON-RPC broadcast enabled; ensure the relayer address is funded for gas"
            ),
            (None, None, Some(_)) => tracing::info!(
                "economy: upstream forward enabled; POST /v1/transactions relays the validated body to the upstream"
            ),
            (None, None, None) => {
                tracing::warn!(
                    "economy: no broadcast provider provisioned; POST /v1/transactions validates + answers 503"
                )
            }
        }
        match &eth_signer {
            Some(s) => tracing::info!(
                relayer = %s.relayer_address(),
                chain_id = settings.names_chain_id,
                "economy: NAMEs chain signer enabled; ensure the relayer address holds ETH for gas and MANA on Ethereum"
            ),
            None => tracing::info!(
                "economy: NAMEs chain signer {}; /v1/broker/names broadcasts nothing",
                settings.names_signer_absence()
            ),
        }
        let contracts = ContractsComponent::new(
            pool.clone(),
            http.clone(),
            settings.contract_addresses_url.clone(),
            settings.contract_addresses_chain_key.clone(),
            settings.collections_chain_id,
            settings.collections_fetch_interval,
        )
        .with_chain(chain.clone());
        let relayer_control = RelayerControl::new(pool.clone());
        let transaction = TransactionComponent::new(
            pool.clone(),
            relayer,
            signer,
            upstream,
            chain,
            relayer_control.clone(),
        );
        let request_limit = request_limit::RequestLimiter::new(
            settings.rate_limit_max_requests,
            settings.rate_limit_window,
        );
        Ok(Self {
            pool,
            http,
            settings,
            transaction,
            contracts,
            eth_signer,
            relayer_control,
            request_limit,
        })
    }

    pub fn with_flags(mut self, flags: Arc<crate::market::features::DappsFlags>) -> Self {
        self.transaction = self.transaction.with_flags(flags);
        self
    }
}

/// The relay's `/v1` routes, behind the write gate: `main.rs` merges it at
/// the root and nests it under `/transactions-api`, beside the Shop's
/// checkout and treasury routers over the same state
/// (`shop::checkout::router`, `shop::treasury::router`), which hold the
/// NAME custody and payments routes.
///
/// The gate is `DATA_WRITES_ENABLED`, except under `CREDITS_TRIAL_MODE`. A
/// trial's relay broadcasts only the trial buyers' meta-transactions (every
/// wallet's with `CREDITS_TRIAL_RELAY_ALL_WALLETS`), through its own capped
/// signer ([`Settings::refuse_an_open_trial_relay`],
/// `TransactionComponent::check_data`): it is how those buyers spend their
/// credits, so it opens with the credits switch, `OPS_WRITES_ENABLED`, and
/// answers the credits 503. With `CREDITS_TRIAL_RELAY_ALL_WALLETS` that gate
/// is deliberate too: the trial's relay is then a public relay for every
/// wallet's admitted operations, open with the operator plane whatever
/// `DATA_WRITES_ENABLED` says. The relayer controls stay open on both gates.
pub fn router(state: SharedState) -> Router {
    let settings = &state.settings;
    let gate = crate::shared::writes::Gate {
        enabled: if settings.trial_mode {
            settings.ops_writes_enabled
        } else {
            settings.data_writes_enabled
        },
        open_while_disabled: RELAYER_CONTROLS,
        refuse: if settings.trial_mode {
            || writes_disabled(crate::shared::writes::WRITES_DISABLED_MESSAGE)
        } else {
            || writes_disabled(DataWrites::DISABLED_MESSAGE)
        },
    };
    let api = Router::new()
        .route(
            "/v1/transactions",
            post(handlers::transactions::send_transaction),
        )
        .route(
            "/v1/transactions/{user_address}",
            get(handlers::transactions::get_user_transactions),
        )
        .route(
            "/v1/contracts/{address}",
            get(handlers::contracts::contracts_address),
        )
        .route("/v1/admin/relayer", get(handlers::admin::relayer_status))
        .route(
            "/v1/admin/relayer/toggle",
            post(handlers::admin::relayer_toggle),
        )
        .route(
            "/v1/admin/relayer/signer",
            post(handlers::admin::relayer_signer),
        )
        .with_state(state);
    // Outside the gate, so a refused write still carries the CORS headers.
    crate::shared::writes::guard_with(api, gate).layer(axum::middleware::from_fn(
        crate::shared::cors::decentraland_cors,
    ))
}

fn writes_disabled(message: &'static str) -> axum::response::Response {
    use axum::response::IntoResponse;

    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        [(axum::http::header::RETRY_AFTER, "3600")],
        axum::Json(serde_json::json!({
            "ok": false,
            "error": "Service Unavailable",
            "message": message,
            "code": errors::code::UNKNOWN,
        })),
    )
        .into_response()
}

/// Emergency controls remain available behind the economy admin bearer with
/// DATA and OPS writes disabled. They atomically write the shared control and
/// its audit; their effect reaches every replica sharing the database.
const RELAYER_CONTROLS: &[&str] = &["/v1/admin/relayer/toggle", "/v1/admin/relayer/signer"];

/// `GET /contracts/addresses.json`, the contract map the old main vhost
/// served from the node's own tree (root only).
pub fn contracts_document_router() -> Router {
    Router::new().route(
        "/contracts/addresses.json",
        get(contracts::addresses_document),
    )
}

/// The old service's `/health` and `/ping`, for the `/transactions-api`
/// nest only (the content server owns both at the root).
pub fn health_router(state: SharedState) -> Router {
    Router::new()
        .route("/health", get(handlers::health::health))
        .route("/ping", get(handlers::health::ping))
        .with_state(state)
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use crate::db::SCHEMA_SQL;

    #[test]
    fn the_schema_carries_every_economy_table_this_module_names() {
        for table in [
            "transactions",
            "price_snapshots",
            "price_overrides",
            "price_override_audit",
        ] {
            assert!(
                SCHEMA_SQL.contains(&format!("CREATE TABLE {SCHEMA}.{table} (")),
                "{table}"
            );
        }
        assert!(
            !SCHEMA_SQL.contains("FROM squid_marketplace")
                && !SCHEMA_SQL.contains("JOIN squid_marketplace"),
            "v2 has no squid database"
        );
    }

    #[test]
    fn relay_mode_prefers_local_providers_and_validate_names_the_variable() {
        let mut s = Settings {
            collections_chain_id: 80_002,
            ..Settings::defaults()
        };
        assert_eq!(s.relay_mode(), "none");
        assert!(!s.can_relay());
        s.transactions_upstream_url = Some("https://transactions-api.decentraland.org".into());
        assert_eq!(s.relay_mode(), "upstream");
        s.meta_tx_broadcast_enabled = true;
        s.relayer_private_key = Some("00".repeat(32));
        assert_eq!(
            s.relay_mode(),
            "upstream",
            "a key without an RPC is not a direct signer"
        );
        let err = s.validate().unwrap_err().to_string();
        assert!(err.contains("RPC_ENDPOINT_POLYGON"), "{err}");
        s.polygon_rpc_url = Some("https://polygon-rpc.example/v3/SECRET".into());
        assert_eq!(s.relay_mode(), "direct");
        assert!(s.validate().is_ok());
        s.oz_relayer_url = Some("https://api.defender.example".into());
        s.oz_relayer_id = Some("id".into());
        s.oz_relayer_api_key = Some("key".into());
        assert_eq!(s.relay_mode(), "oz");
        s.polygon_rpc_url = Some("http://127.0.0.1:8545".into());
        let err = s.validate().unwrap_err().to_string();
        assert!(
            err.contains("RPC_ENDPOINT_POLYGON") && !err.contains("127.0.0.1"),
            "{err}"
        );
    }

    /// A Polygon mainnet relay never forwards to the upstream transactions
    /// API: the setting refuses the start, naming the variable and the
    /// signers to provision instead, whatever else is provisioned. A
    /// testnet relay may forward.
    #[test]
    fn a_polygon_mainnet_relay_refuses_the_upstream_forward() {
        let upstream = Some("https://transactions-api.example/SECRET".to_string());
        let mainnet = Settings {
            transactions_upstream_url: upstream.clone(),
            ..Settings::defaults()
        };
        assert_eq!(mainnet.collections_chain_id, 137);
        let err = mainnet.validate().unwrap_err().to_string();
        assert!(
            err.contains("TRANSACTIONS_UPSTREAM_URL")
                && err.contains("OZ_RELAYER_URL")
                && err.contains("RELAYER_PRIVATE_KEY_FILE")
                && !err.contains("SECRET"),
            "{err}"
        );
        let with_signer = Settings {
            meta_tx_broadcast_enabled: true,
            relayer_private_key: Some("00".repeat(32)),
            polygon_rpc_url: Some("https://polygon-rpc.example".into()),
            ..mainnet
        };
        assert!(
            with_signer.validate().is_err(),
            "a signer of its own does not make the forward acceptable"
        );
        let signer_only = Settings {
            transactions_upstream_url: None,
            ..with_signer
        };
        assert!(signer_only.validate().is_ok());
        assert_eq!(signer_only.relay_mode(), "direct");
        let testnet = Settings {
            collections_chain_id: 80_002,
            transactions_upstream_url: upstream,
            ..Settings::defaults()
        };
        assert!(testnet.validate().is_ok());
        assert_eq!(testnet.relay_mode(), "upstream");
    }
}
