// from: credits-server@ca28818:src/controllers/handlers/get-credits-name-route.ts, src/logic/cross-chain-routes/across-component.ts
//! NAME registration paid with credits. The buyer gets one credit for the NAME
//! (`POST /credits/credits/authorize` with a `name` line, `batch.rs`), then asks
//! for the route (`GET /v1/names/credit-route`, legacy
//! `/credits/credits-name-route`): the node asks Across for a bridge of the NAME
//! price from Polygon MANA to Ethereum MANA, checks the answer against the
//! allowed contracts' ABI ([`route`]) and co-signs it as the custom external
//! call the CreditsManager runs through dcl-one's own
//! `RegisterNameCrossChainExecutor`. The buyer sends both in one `useCredits`.
//!
//! - **What is signed.** `externalCall = { target: our executor, selector:
//!   execute, data: (periphery, swapTx.data, fee buffer), expiresAt, salt }`,
//!   with `salt = keccak256(abi.encode("dcl-one:name-route:v1", name,
//!   beneficiary))[0:16] ‖ 16 random bytes`: the NAME and its beneficiary are
//!   readable in a field the signature covers, and the random half keeps each
//!   call single-use on chain. The beneficiary is always the signer, and the
//!   call expires with Across's quote, at most [`ROUTE_TTL_SECS`] away.
//! - **Why it reaches no resale.** The manager runs a custom call only with a
//!   co-signature of `EXTERNAL_CALL_SIGNER_ROLE`, and this node co-signs only
//!   routes whose every Ethereum call is pinned: approve the controller,
//!   `register(name, signer)`, return what is left. The executor is dcl-one's
//!   own deploy, never one of the shared upstream executors, which the issuance
//!   gate still refuses to see allowed on the manager.
//! - **One route, one relay.** Each issued route is stored by the manager's own
//!   hash of the call (`credits.name_routes`, [`guard_relayed`]); the relay
//!   accepts a `useCredits` to the executor only for a stored, unexpired,
//!   unrelayed route of its sender, with the one NAME credit this node issued
//!   for the same NAME. A route is marked relayed before the transaction is
//!   simulated, so a send that fails takes a new route.
//! - **What it can cost.** A route is checked against the allow-listed
//!   contracts' ABI and the node's own MANA rate. A wrong quote can cost at
//!   most the fee buffer when the NAME registers. When it doesn't (the NAME
//!   was registered meanwhile), the credit is spent, the recovery address
//!   receives the deposit, and up to the rate tolerance plus the fee buffer is
//!   not recovered; support re-issues the credit by hand. A deposit Across
//!   does not fill is refunded in USDC to the executor, whose admin withdraws
//!   it with `withdrawERC20`.
//!
//! A node issues routes only with all of these, beside what a purchase with
//! credits needs; without any, the route answers 503 naming it and a NAME line
//! is refused at authorization:
//!
//! | Requirement | Where |
//! | --- | --- |
//! | The credits chain is Polygon | `CREDITS_MANAGER_CONTRACT` and the CreditUsed index on chain 137 |
//! | The executor, paired with the manager | `RegisterNameCrossChainExecutor_DCL_ONE` beside `CreditsManager_DCL_ONE` in `evm/addresses.json` (the Shop reads the same entry) |
//! | Where leftovers and a failed registration's value go | `CREDITS_NAME_ROUTE_RECOVERY`, an Ethereum address |
//! | The quote | `CREDITS_NAME_ROUTE_ACROSS_API_URL` (the mirror posture names Across's public API) |
//! | The co-signer | `CREDITS_EXTERNAL_CALL_SIGNER_KEY_FILE`, holding `EXTERNAL_CALL_SIGNER_ROLE` on the manager |
//! | The manager allows the executor | `allowCustomExternalCall(<executor>, 0xfd165a73, true)` by the manager's admin |
//! | The executor serves the manager | its `creditsManager()` is the manager, its `executor()` the pinned periphery, unpaused, funded with MANA for the fee buffers |
//!
//! The gate reads the on-chain facts before anything is quoted, stored or
//! signed, and keeps the answer for a minute. `CREDITS_NAME_ROUTE_MAX_OVERHEAD_MANA`
//! (40) caps the MANA a route may take over the NAME price and
//! `CREDITS_NAME_ROUTE_RATE_TOLERANCE_BPS` (1000) how far below the NAME's value
//! at the MANA/USD rate its deposit may be.

pub mod across;
pub mod route;

#[cfg(test)]
mod fork_tests;
#[cfg(test)]
mod route_tests;
#[cfg(test)]
mod tests;

use std::str::FromStr;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use alloy_primitives::{Address, B256, U256};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::digest::{ExternalCallIdentity, TreasuryWallet, bytes32_hex};
use super::errors::ApiError;
use crate::http::Outbound;
use crate::policy_entry::EXECUTOR_EXECUTE_SELECTOR;
use crate::shared::limits::{RateLimitDecision, RateLimiter};
use crate::types::{ChainId, CustomEffect, EvmAddress, ExternalCall, ManaUsdRate, NameLabel};
use route::{NAME_PRICE_WEI, POLYGON_TO_ETHEREUM, Pins, Refusal, Terms};

pub const SOURCE: &str = "credits-name-route";
pub const CONFIGURE: &str = "CREDITS_NAME_ROUTE_RECOVERY";
pub const DEFAULT_MAX_OVERHEAD_MANA: u32 = 40;
pub const DEFAULT_RATE_TOLERANCE_BPS: u32 = 1_000;
/// The furthest a tolerance may go: a deposit worth half the NAME.
pub const MAX_RATE_TOLERANCE_BPS: u32 = 5_000;
/// A route lives at most this long (upstream's fallback expiry), and never
/// past Across's quote.
pub const ROUTE_TTL_SECS: u64 = 600;
/// A quote that expires sooner than this is not worth signing.
pub const MIN_ROUTE_LIFE_SECS: u64 = 60;
/// Routes one wallet may ask for a minute.
pub const ROUTES_PER_MINUTE: u32 = 10;
/// The authorization line a NAME credit carries (`batch.rs`).
const NAME_SALE_KIND: &str = "primary_name_registration";

static ROUTES: LazyLock<RateLimiter> = LazyLock::new(|| {
    RateLimiter::new(
        crate::shared::fleet_share::share(ROUTES_PER_MINUTE),
        Duration::from_secs(60),
    )
});

/// The NAME route's settings, parsed at startup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub recovery: Option<Address>,
    /// `None` (empty): no quote can be asked for, so NAME routes are off.
    pub across_api_url: Option<String>,
    pub integrator_id: [u8; 2],
    pub max_overhead_wei: U256,
    pub rate_tolerance_bps: u32,
}

impl Settings {
    pub fn parse(
        recovery: Option<&str>,
        across_api_url: &str,
        integrator_id: &str,
        max_overhead_mana: u32,
        rate_tolerance_bps: u32,
    ) -> anyhow::Result<Self> {
        let recovery = match recovery.map(str::trim).filter(|r| !r.is_empty()) {
            None => None,
            Some(text) => {
                let address = EvmAddress::parse(text).map_err(|_| {
                    anyhow::anyhow!("CREDITS_NAME_ROUTE_RECOVERY: {text:?} is not an address")
                })?;
                if address.address() == Address::ZERO {
                    anyhow::bail!("CREDITS_NAME_ROUTE_RECOVERY must not be the zero address");
                }
                Some(address.address())
            }
        };
        let across_api_url = Some(across_api_url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty());
        if let Some(url) = &across_api_url
            && !(url.starts_with("https://") && crate::http::is_safe_http_url(url))
        {
            anyhow::bail!("CREDITS_NAME_ROUTE_ACROSS_API_URL must be a public https URL");
        }
        let integrator_id = integrator_id
            .trim()
            .strip_prefix("0x")
            .filter(|hex| hex.len() == 4)
            .and_then(|hex| hex::decode(hex).ok())
            .and_then(|bytes| <[u8; 2]>::try_from(bytes).ok())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "CREDITS_NAME_ROUTE_ACROSS_INTEGRATOR_ID must be 0x and 4 hex digits"
                )
            })?;
        let max_overhead_wei =
            U256::from(max_overhead_mana) * U256::from(10u8).pow(U256::from(18u8));
        // The executor's fee buffer must never fund a second registration.
        if max_overhead_mana == 0 || max_overhead_wei >= NAME_PRICE_WEI {
            anyhow::bail!("CREDITS_NAME_ROUTE_MAX_OVERHEAD_MANA must be between 1 and 99");
        }
        if rate_tolerance_bps > MAX_RATE_TOLERANCE_BPS {
            anyhow::bail!(
                "CREDITS_NAME_ROUTE_RATE_TOLERANCE_BPS must be at most {MAX_RATE_TOLERANCE_BPS}"
            );
        }
        Ok(Self {
            recovery,
            across_api_url,
            integrator_id,
            max_overhead_wei,
            rate_tolerance_bps,
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::parse(
            None,
            "",
            across::DEFAULT_INTEGRATOR_ID,
            DEFAULT_MAX_OVERHEAD_MANA,
            DEFAULT_RATE_TOLERANCE_BPS,
        )
        .expect("the defaults parse")
    }
}

/// The contract registry the node and the Shop share (`evm/addresses.json`).
static REGISTRY: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../evm/addresses.json")).expect("the registry parses")
});

/// The registry key of dcl-one's executor, beside `CreditsManager_DCL_ONE`.
pub const REGISTRY_EXECUTOR: &str = "RegisterNameCrossChainExecutor_DCL_ONE";
const REGISTRY_MANAGER: &str = "CreditsManager_DCL_ONE";

/// The executor tests stand in for an undeployed one.
#[cfg(test)]
pub(crate) const TEST_EXECUTOR: Address =
    alloy_primitives::address!("0x00000000000000000000000000000000000e1e1e");

fn registry_network(chain_id: u64) -> Option<&'static str> {
    match chain_id {
        137 => Some("matic"),
        80002 => Some("amoy"),
        _ => None,
    }
}

fn registry_address(network: &str, key: &str) -> Option<Address> {
    REGISTRY[network][key]
        .as_str()
        .and_then(|a| Address::from_str(a.trim()).ok())
}

/// dcl-one's NAME executor on `chain_id`, the one paired with `manager` in the
/// registry; `None` when the registry names none (not deployed) or `manager`
/// is not dcl-one's. Tests stand [`TEST_EXECUTOR`] in for an undeployed one.
pub fn registry_executor(chain_id: u64, manager: Address) -> Option<Address> {
    let network = registry_network(chain_id)?;
    if registry_address(network, REGISTRY_MANAGER) != Some(manager) {
        return None;
    }
    let executor = registry_address(network, REGISTRY_EXECUTOR);
    #[cfg(test)]
    let executor = executor.or(Some(TEST_EXECUTOR));
    executor
}

/// dcl-one's NAME executors on `chain_id`: the targets the relay decodes as a
/// NAME route ([`CustomEffect::NameRoute`]); never a shared upstream one.
pub fn registry_executors(chain_id: u64) -> Vec<Address> {
    let Some(network) = registry_network(chain_id) else {
        return Vec::new();
    };
    let executor = registry_address(network, REGISTRY_EXECUTOR);
    #[cfg(test)]
    let executor = executor.or(Some(TEST_EXECUTOR));
    executor
        .into_iter()
        .filter(|a| !crate::policy_entry::passthrough_executors(ChainId(chain_id)).contains(a))
        .collect()
}

/// Who holds a NAME: the node's names index, or a test's table.
#[async_trait]
pub trait NameHolders: Send + Sync {
    /// `Ok(true)` when anyone holds `label` (any case); `Err` when the index
    /// cannot say now.
    async fn is_held(&self, label: &str) -> Result<bool, String>;
}

/// The names index, read as an authorization reads it: a stale or
/// unpublished index cannot say.
pub struct IndexHolders(pub Arc<dyn crate::chain_index::names::NameAuthority>);

#[async_trait]
impl NameHolders for IndexHolders {
    async fn is_held(&self, label: &str) -> Result<bool, String> {
        use crate::chain_index::names::{NamesError, Purpose};
        match self.0.name_owner(label, Purpose::Authorize).await {
            Ok(answer) => Ok(answer.value.is_some()),
            // Two holders of one label: certainly not free.
            Err(NamesError::Ambiguous(_)) => Ok(true),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// NAME routes on this node, fully configured.
pub struct NameRoutes {
    pub pins: Pins,
    pub chain_id: u64,
    pub manager: Address,
    pub executor: Address,
    pub recovery: Address,
    pub tag: [u8; 8],
    pub max_overhead_wei: U256,
    pub rate_tolerance_bps: u32,
    pub(crate) credits_signer: TreasuryWallet,
    pub(crate) co_signer: TreasuryWallet,
    pub(crate) quotes: Arc<dyn across::Quotes>,
}

impl std::fmt::Debug for NameRoutes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NameRoutes")
            .field("chain_id", &self.chain_id)
            .field("manager", &self.manager)
            .field("executor", &self.executor)
            .finish_non_exhaustive()
    }
}

/// Whether this node issues NAME routes, and if not, why.
#[derive(Debug, Clone)]
pub enum Availability {
    On(Arc<NameRoutes>),
    Off(String),
}

impl NameRoutes {
    /// The routes `settings` configure, over Across through `http`.
    pub fn from_settings(settings: &super::Settings, http: Outbound) -> Availability {
        let route = &settings.name_route;
        let Some(url) = route.across_api_url.as_deref() else {
            return Availability::Off(
                "NAME routes are off: CREDITS_NAME_ROUTE_ACROSS_API_URL is empty".into(),
            );
        };
        let quotes = Arc::new(across::AcrossApi::new(
            http,
            url,
            &format!("0x{}", hex::encode(route.integrator_id)),
            across::DEFAULT_TIMEOUT,
        ));
        Self::configured(settings, quotes)
    }

    /// As [`Self::from_settings`], over `quotes`.
    pub fn configured(settings: &super::Settings, quotes: Arc<dyn across::Quotes>) -> Availability {
        let route = &settings.name_route;
        let Some(recovery) = route.recovery else {
            return Availability::Off(
                "NAME routes are off: CREDITS_NAME_ROUTE_RECOVERY is unset".into(),
            );
        };
        if !settings.credits_onchain_authorize_enabled {
            return Availability::Off(
                "NAME routes are off: CREDITS_ONCHAIN_AUTHORIZE_ENABLED is false".into(),
            );
        }
        let Ok(chain_id) = u64::try_from(settings.usage.chain_id) else {
            return Availability::Off(
                "NAME routes are off: the credits chain is out of range".into(),
            );
        };
        if chain_id != POLYGON_TO_ETHEREUM.origin_chain_id {
            return Availability::Off(format!(
                "NAME routes run on Polygon only; the credits chain is {chain_id}"
            ));
        }
        let Some(manager) = settings
            .credits_manager_contract
            .as_deref()
            .and_then(|m| EvmAddress::parse(m).ok())
            .map(|m| m.address())
        else {
            return Availability::Off(
                "NAME routes are off: CREDITS_MANAGER_CONTRACT is unset".into(),
            );
        };
        if let Some(why) = super::settlement::shared_manager(manager) {
            return Availability::Off(format!("NAME routes are off: {why}"));
        }
        let Some(executor) = registry_executor(chain_id, manager) else {
            return Availability::Off(format!(
                "NAME routes are off: no {REGISTRY_EXECUTOR} pairs with CREDITS_MANAGER_CONTRACT in the contract registry"
            ));
        };
        if crate::policy_entry::passthrough_executors(ChainId(chain_id)).contains(&executor) {
            return Availability::Off(
                "NAME routes are off: the executor is a shared upstream one".into(),
            );
        }
        let Some(credits_key) = settings.credits_signer_key.as_deref() else {
            return Availability::Off(
                "NAME routes are off: CREDITS_SIGNER_KEY_FILE is unset".into(),
            );
        };
        let Some(co_signer_key) = settings.credits_external_call_signer_key.as_deref() else {
            return Availability::Off(
                "NAME routes are off: CREDITS_EXTERNAL_CALL_SIGNER_KEY_FILE is unset".into(),
            );
        };
        let (Ok(credits_signer), Ok(co_signer)) = (
            TreasuryWallet::from_hex(credits_key),
            TreasuryWallet::from_hex(co_signer_key),
        ) else {
            return Availability::Off(
                "NAME routes are off: a credits signer key does not parse".into(),
            );
        };
        Availability::On(Arc::new(Self {
            pins: POLYGON_TO_ETHEREUM,
            chain_id,
            manager,
            executor,
            recovery,
            tag: route::integrator_tag(route.integrator_id),
            max_overhead_wei: route.max_overhead_wei,
            rate_tolerance_bps: route.rate_tolerance_bps,
            credits_signer,
            co_signer,
            quotes,
        }))
    }
}

/// `GET /v1/names/credit-route`'s query.
#[derive(Debug, Default, serde::Deserialize)]
pub struct Query {
    pub name: Option<String>,
    #[serde(rename = "chainId")]
    pub chain_id: Option<String>,
    pub provider: Option<String>,
}

/// Why no route is answered, each as upstream answers it.
#[derive(Debug)]
pub enum RouteError {
    Api(ApiError),
    /// 404 `NAMES_DISABLED`: NAMEs are not sold with credits on that chain.
    Closed,
    /// 400: the request is wrong, or the NAME is taken.
    Invalid(String),
    /// 503 `ROUTE_COST_TOO_HIGH`.
    CostTooHigh,
    /// 503 `ROUTE_UNAVAILABLE`: no route passes the checks now.
    Unavailable(String),
    /// 429.
    RateLimited,
}

impl From<ApiError> for RouteError {
    fn from(e: ApiError) -> Self {
        Self::Api(e)
    }
}

impl axum::response::IntoResponse for RouteError {
    fn into_response(self) -> axum::response::Response {
        use axum::http::{StatusCode, header};
        let coded = |status: StatusCode, error: &str, code: &str| {
            (
                status,
                axum::Json(json!({ "ok": false, "error": error, "message": error, "code": code })),
            )
                .into_response()
        };
        match self {
            Self::Api(e) => e.into_response(),
            Self::Closed => coded(StatusCode::NOT_FOUND, "Name registration is not enabled", "NAMES_DISABLED"),
            Self::Invalid(message) => {
                (StatusCode::BAD_REQUEST, axum::Json(json!({ "ok": false, "error": message, "message": message })))
                    .into_response()
            }
            Self::CostTooHigh => coded(
                StatusCode::SERVICE_UNAVAILABLE,
                "Name registration is temporarily unavailable due to high network costs. Please try again later.",
                "ROUTE_COST_TOO_HIGH",
            ),
            Self::Unavailable(_) => coded(
                StatusCode::SERVICE_UNAVAILABLE,
                "Route not available at the moment. Please try again later.",
                "ROUTE_UNAVAILABLE",
            ),
            Self::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "6")],
                axum::Json(json!({ "error": "Too many requests. Slow down and try again shortly.", "retryAfterSeconds": 6 })),
            )
                .into_response(),
        }
    }
}

/// The route for `query`, signed for `signer` (lowercased address) at `now_s`.
pub async fn issue(
    state: &super::State,
    signer: &str,
    query: &Query,
    now_s: u64,
) -> Result<Value, RouteError> {
    let provider = query.provider.as_deref().map(str::trim).unwrap_or("across");
    if !provider.eq_ignore_ascii_case("across") {
        return Err(RouteError::Invalid(format!(
            "Invalid provider: {provider}. Must be 'across'."
        )));
    }
    let (Some(name), Some(chain)) = (query.name.as_deref(), query.chain_id.as_deref()) else {
        return Err(RouteError::Invalid(
            "Missing required parameters: name, chainId".into(),
        ));
    };
    let chain_id: u64 = chain
        .trim()
        .parse()
        .map_err(|_| RouteError::Invalid(format!("Invalid chainId: {chain}")))?;
    if chain_id != POLYGON_TO_ETHEREUM.origin_chain_id {
        return if chain_id == 80002 {
            Err(RouteError::Closed)
        } else {
            Err(RouteError::Invalid(format!(
                "Unsupported chain: {chain_id}"
            )))
        };
    }
    let routes = match &state.name_routes {
        Availability::On(routes) => routes.clone(),
        Availability::Off(why) => {
            return Err(ApiError::source_unavailable(SOURCE, CONFIGURE, why.clone()).into());
        }
    };
    if ROUTES.check(signer) == RateLimitDecision::Deny {
        return Err(RouteError::RateLimited);
    }
    // The bytes `register` receives, hashed into the salt and confirmed by the
    // buyer: the registrar's form exactly, never re-normalized here.
    let label = NameLabel::parse(name).map_err(|_| {
        RouteError::Invalid(
            "Invalid name. Names must be 2-15 characters, ASCII letters and digits only.".into(),
        )
    })?;
    let beneficiary = EvmAddress::parse(signer)
        .map_err(|_| ApiError::bad_request("Invalid or missing signed-fetch authentication"))?
        .address();

    let Some(holders) = state.name_holders.as_ref() else {
        return Err(RouteError::Unavailable(
            "no names index answers on this node".into(),
        ));
    };
    match holders.is_held(label.as_str()).await {
        Ok(false) => {}
        Ok(true) => {
            return Err(RouteError::Invalid(
                "Name is not available. It may already be registered.".into(),
            ));
        }
        Err(why) => {
            return Err(RouteError::Unavailable(format!(
                "the names index cannot say: {why}"
            )));
        }
    }

    let gate = match state
        .gate
        .check(routes.manager, routes.credits_signer.signer())
        .await
    {
        Ok(()) => {
            state
                .gate
                .check_name_route(
                    routes.manager,
                    routes.co_signer.signer(),
                    routes.executor,
                    routes.pins.periphery,
                )
                .await
        }
        refused => refused,
    };
    if let Err(why) = gate {
        return Err(ApiError::source_unavailable(
            super::settlement::GATE_SOURCE,
            super::settlement::GATE_CONFIGURE,
            format!("NAME routes are refused: {why}"),
        )
        .into());
    }

    let rate = state.pricing.fetch_mana_usd().await?;
    let rate = ManaUsdRate::parse_usd_per_mana(&rate).ok_or_else(|| {
        ApiError::Internal(format!("oracle rate {rate:?} is not a positive decimal"))
    })?;
    let min_output_amount = route::min_output_amount(
        rate.rate(),
        rate.decimals(),
        routes.pins.output_token_decimals,
        routes.rate_tolerance_bps,
    )
    .filter(|floor| !floor.is_zero())
    .ok_or_else(|| {
        RouteError::Unavailable("the NAME price has no value at the MANA/USD rate".into())
    })?;

    let request = across::QuoteRequest {
        executor: routes.executor,
        recovery: routes.recovery,
        name: label.as_str().to_string(),
        beneficiary,
    };
    let quote = routes
        .quotes
        .swap_approval(&routes.pins, &request)
        .await
        .map_err(RouteError::Unavailable)?;
    let expires_at = quote
        .expires_at
        .unwrap_or(now_s + ROUTE_TTL_SECS)
        .min(now_s + ROUTE_TTL_SECS);
    if expires_at < now_s + MIN_ROUTE_LIFE_SECS {
        return Err(RouteError::Unavailable(
            "Across's quote expires too soon".into(),
        ));
    }
    let terms = Terms {
        executor: routes.executor,
        recovery: routes.recovery,
        name: label.as_str().to_string(),
        beneficiary,
        max_overhead_wei: routes.max_overhead_wei,
        min_output_amount,
        expires_at,
        tag: routes.tag,
    };
    let checked = match route::check(&routes.pins, &terms, quote.to, quote.chain_id, &quote.data) {
        Ok(checked) => checked,
        Err(Refusal::CostTooHigh { overhead_wei }) => {
            tracing::warn!(address = %signer, quote = %quote.id, overhead_wei = %overhead_wei, cap_wei = %routes.max_overhead_wei, "refused a NAME route: Across's overhead is over the cap");
            return Err(RouteError::CostTooHigh);
        }
        Err(Refusal::Shape(why)) => {
            tracing::warn!(address = %signer, quote = %quote.id, why, "refused a NAME route");
            return Err(RouteError::Unavailable(why.to_string()));
        }
    };

    let random = super::batch::getrandom_32()
        .ok_or_else(|| ApiError::Internal("CSPRNG unavailable".into()))?;
    let mut half = [0u8; 16];
    half.copy_from_slice(&random[..16]);
    let call = signed_call(
        &routes,
        beneficiary,
        label.as_str(),
        &quote,
        checked.fee_buffer_wei,
        expires_at,
        half,
    );
    store(&state.credits.pool, &call, label.as_str(), &quote.id).await?;
    let signature = routes
        .co_signer
        .sign_external_call(&call)
        .map_err(|e| ApiError::Internal(format!("external call signing failed: {e}")))?;
    tracing::info!(address = %signer, name = %label.as_str(), quote = %quote.id, call_hash = %bytes32_hex(call.hash()), overhead_wei = %checked.overhead_wei, fee_buffer_wei = %checked.fee_buffer_wei, "issued a NAME route");
    Ok(answer(&routes, &call, &signature, &quote))
}

/// The custom external call a checked quote becomes.
pub(crate) fn signed_call(
    routes: &NameRoutes,
    beneficiary: Address,
    name: &str,
    quote: &across::Quote,
    fee_buffer_wei: U256,
    expires_at: u64,
    random: [u8; 16],
) -> ExternalCallIdentity {
    ExternalCallIdentity {
        sender: beneficiary,
        chain_id: routes.chain_id,
        manager: routes.manager,
        target: routes.executor,
        selector: EXECUTOR_EXECUTE_SELECTOR,
        data: route::execute_data(quote.to, &quote.data, fee_buffer_wei),
        expires_at: U256::from(expires_at),
        salt: route::salt(name, beneficiary, random),
    }
}

/// The wire shape the Shop reads (`NameCreditRoute`), upstream's.
pub(crate) fn answer(
    routes: &NameRoutes,
    call: &ExternalCallIdentity,
    signature: &str,
    quote: &across::Quote,
) -> Value {
    json!({
        "externalCall": {
            "target": format!("{:#x}", call.target),
            "selector": format!("0x{}", hex::encode(call.selector)),
            "data": format!("0x{}", hex::encode(&call.data)),
            "expiresAt": u64::try_from(call.expires_at).unwrap_or(u64::MAX),
            "salt": bytes32_hex(call.salt),
        },
        "customExternalCallSignature": signature,
        "quoteId": quote.id,
        "estimatedRouteDuration": quote.expected_fill_time,
        "fromChainId": routes.chain_id.to_string(),
        "toChainId": routes.pins.destination_chain_id.to_string(),
        "provider": "across",
    })
}

fn timestamp(seconds: u64) -> Result<chrono::NaiveDateTime, ApiError> {
    i64::try_from(seconds)
        .ok()
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
        .map(|t| t.naive_utc())
        .ok_or_else(|| ApiError::Internal("a NAME route's expiry is out of range".into()))
}

/// Records an issued route: its hash, whose it is and what it registers.
async fn store(
    pool: &sqlx::PgPool,
    call: &ExternalCallIdentity,
    name: &str,
    quote_id: &str,
) -> Result<(), ApiError> {
    let expires_at = u64::try_from(call.expires_at)
        .map_err(|_| ApiError::Internal("a NAME route's expiry is out of range".into()))?;
    sqlx::query(
        "INSERT INTO credits.name_routes (call_hash, sender, chain_id, manager, name, quote_id, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(bytes32_hex(call.hash()))
    .bind(format!("{:#x}", call.sender))
    .bind(crate::types::chain_id_column::<i64>(call.chain_id).map_err(|e| ApiError::Internal(e.to_string()))?)
    .bind(format!("{:#x}", call.manager))
    .bind(name)
    .bind(quote_id)
    .bind(timestamp(expires_at)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether a relayed `useCredits` to the NAME executor spends, once, a route
/// this node issued to its sender on this chain and `manager`, unexpired, with
/// the one NAME credit this node issued to the same sender for the same NAME:
/// `max_credited` at most the credit's value, `max_uncredited` at most what the
/// credit leaves of the NAME price. Marks the route relayed. `Err` says why not.
pub async fn guard_relayed(
    pool: &sqlx::PgPool,
    chain_id: ChainId,
    sender: EvmAddress,
    manager: Address,
    call: &crate::policy_entry::UseCreditsCall,
) -> Result<(), String> {
    let ExternalCall::Custom {
        effect: CustomEffect::NameRoute,
        ..
    } = &call.call
    else {
        return Err("the call is not a NAME route".to_string());
    };
    let [credit] = call.credits.as_slice() else {
        return Err("a NAME route spends exactly one credit".to_string());
    };
    if call.max_credited.get() > credit.value.get() {
        return Err("a NAME route credits no more than its credit".to_string());
    }
    let gap = NAME_PRICE_WEI.saturating_sub(credit.value.get());
    if call.max_uncredited.get() > gap {
        return Err(
            "a NAME route takes no more MANA than its credit leaves of the NAME price".to_string(),
        );
    }
    let expires_at = u64::try_from(credit.expires_at)
        .ok()
        .and_then(|seconds| timestamp(seconds).ok())
        .ok_or("the credit's expiry is out of range")?;
    let call_hash = ExternalCallIdentity {
        sender: sender.address(),
        chain_id: chain_id.0,
        manager,
        target: call.sent.target,
        selector: call.sent.selector,
        data: call.sent.data.clone(),
        expires_at: call.sent.expires_at,
        salt: B256::from(call.sent.salt),
    }
    .hash();
    let chain = crate::types::chain_id_column::<i64>(chain_id.0).map_err(|e| e.to_string())?;
    let relayed: Option<String> = sqlx::query_scalar(
        "UPDATE credits.name_routes r SET relayed_at = $7 \
         WHERE r.call_hash = $1 AND r.sender = $2 AND r.chain_id = $3 AND r.manager = $4 \
           AND r.expires_at > $7 AND r.relayed_at IS NULL \
           AND EXISTS (SELECT 1 FROM credits.authorizations a \
                       WHERE a.id = $5 AND a.address = r.sender AND a.status = 'authorized' \
                         AND a.chain_id = r.chain_id AND a.contract = r.manager \
                         AND a.amount_wei = $6::numeric AND a.expires_at = $8 AND a.expires_at > $7 \
                         AND EXISTS (SELECT 1 FROM credits.authorization_lines l \
                                     WHERE l.authorization_id = a.id AND l.sale_kind = $9 \
                                       AND lower(l.registered_name) = lower(r.name))) \
         RETURNING r.name",
    )
    .bind(bytes32_hex(call_hash))
    .bind(sender.to_string())
    .bind(chain)
    .bind(format!("{manager:#x}"))
    .bind(bytes32_hex(B256::from(credit.salt)))
    .bind(credit.value.get().to_string())
    .bind(super::store::now())
    .bind(expires_at)
    .bind(NAME_SALE_KIND)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "the NAME route of a relayed useCredits could not be read");
        "the NAME route could not be read; try again".to_string()
    })?;
    match relayed {
        Some(_) => Ok(()),
        None => Err(
            "no live, unrelayed NAME route of this node, with its NAME credit, covers this call"
                .to_string(),
        ),
    }
}
