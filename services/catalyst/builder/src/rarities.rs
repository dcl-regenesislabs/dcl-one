//! `GET /v1/rarities` and `GET /v1/rarities/:name`: the rarities the node's
//! Polygon chain's rarities-with-oracle contract holds ([`crate::network`],
//! over `RPC_ENDPOINT_POLYGON`), as builder-server answers them.
//! `raritiesCount()` and `rarities(i)` give each `name`, `maxSupply` and USD
//! `price` (`id` is the name), and `getRarityByName` the same rarity priced
//! in MANA. An RPC that answers another chain can't tell.
//!
//! The contract is `contracts/managers/RaritiesWithOracle.sol` of
//! `github.com/decentraland/wearables-contracts` at
//! `8d83943c55f5c355d954e0087d46af158f946fbe`: `rarities` is a public array
//! of `Rarity { string name; uint256 maxSupply; uint256 price }`, whose
//! generated getter answers the three members, and `getRarityByName` answers
//! the stored rarity with its price rated by the contract's oracle.
//!
//! The list is read at once (at most [`MAX_RARITIES`]), and the oracle once
//! per listed name, never for a name a request brings. The contract holds
//! the rarities in insertion order; they are answered by name, the order the
//! collections subgraph listed them in (it returned them by `id`, the name).
//! The whole read is kept [`RARITIES_TTL`] ([`crate::kept`]). A read that
//! fails, a list that is empty, longer than [`MAX_RARITIES`] or malformed,
//! or an oracle answer for another name can't tell: 503, never an empty
//! list.

use std::sync::Arc;
use std::time::Duration;

use alloy_primitives::{U256, hex};
use alloy_sol_types::{SolCall, sol};
use dcl_http::Outbound;
use dcl_http::jsonrpc::Rpc;
use serde::Serialize;
use serde_json::json;

use crate::State;
use crate::http::ApiError;
use crate::kept::{FETCH_TIMEOUT, Kept};
use crate::network::Network;

/// How long a good read answers.
pub const RARITIES_TTL: Duration = Duration::from_secs(60);
/// The most rarities a read accepts.
pub const MAX_RARITIES: usize = 100;
const NAME_MAX: usize = 64;

sol! {
    struct OracleRarity { string name; uint256 maxSupply; uint256 price; }
    function raritiesCount() external view returns (uint256);
    function rarities(uint256 index) external view returns (string name, uint256 maxSupply, uint256 price);
    function getRarityByName(string rarity) external view returns (OracleRarity);
}

/// A rarity's price in each currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Prices {
    #[serde(rename = "MANA")]
    pub mana: String,
    #[serde(rename = "USD")]
    pub usd: String,
}

/// One rarity as the routes answer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rarity {
    pub id: String,
    pub name: String,
    pub price: String,
    #[serde(rename = "maxSupply")]
    pub max_supply: String,
    pub prices: Prices,
}

pub type RarityList = Arc<Vec<Rarity>>;

/// The rarities read and its cache.
pub struct Rarities {
    kept: Kept<RarityList>,
}

impl Default for Rarities {
    fn default() -> Self {
        Self {
            kept: Kept::new(RARITIES_TTL),
        }
    }
}

impl Rarities {
    /// Every rarity, waiting for a read when none is kept; 503 when the
    /// contract can't tell.
    pub async fn all(&self, state: &State) -> Result<RarityList, ApiError> {
        self.kept
            .get(|| {
                fetch(
                    state.http.clone(),
                    state.settings.network,
                    state.settings.polygon_rpc_url.clone(),
                )
            })
            .await
            .ok_or_else(|| {
                ApiError::service_unavailable("The rarities are not available. Try again later.")
            })
    }

    /// The rarity named `name`; 404 when the contract holds none.
    pub async fn named(&self, state: &State, name: &str) -> Result<Rarity, ApiError> {
        self.all(state)
            .await?
            .iter()
            .find(|r| r.name == name)
            .cloned()
            .ok_or_else(|| {
                ApiError::not_found("Rarity not found").with_data(json!({ "name": name }))
            })
    }
}

async fn fetch(http: Outbound, network: Network, rpc: Option<String>) -> Option<RarityList> {
    let error = match tokio::time::timeout(FETCH_TIMEOUT, read(&http, &network, rpc)).await {
        Ok(Ok(rarities)) => return Some(Arc::new(rarities)),
        Ok(Err(error)) => error,
        Err(_) => "timed out".to_string(),
    };
    tracing::warn!(error = %error, "builder rarities read failed; the rarities routes answer 503");
    None
}

async fn call<C: SolCall>(
    rpc: &Rpc<'_>,
    network: &Network,
    what: &str,
    call: &C,
) -> Result<C::Return, String> {
    let answer = rpc
        .call_hex(
            "eth_call",
            json!([{ "to": network.rarities_with_oracle, "data": hex::encode_prefixed(call.abi_encode()) }, "latest"]),
        )
        .await
        .map_err(|e| format!("{what}: {e}"))?;
    let bytes = hex::decode(&answer).map_err(|_| format!("{what}: no hex"))?;
    C::abi_decode_returns(&bytes).map_err(|_| format!("{what}: malformed answer"))
}

async fn read(
    http: &Outbound,
    network: &Network,
    rpc: Option<String>,
) -> Result<Vec<Rarity>, String> {
    let rpc = rpc.ok_or("no Polygon RPC")?;
    let rpc = Rpc::new(http, &rpc).with_timeout(FETCH_TIMEOUT);
    let chain = rpc
        .call_hex("eth_chainId", json!([]))
        .await
        .map_err(|e| format!("chain id: {e}"))?;
    if !network.answers(&chain) {
        return Err(network.other_chain(&chain));
    }
    let count = call(&rpc, network, "rarities count", &raritiesCountCall {}).await?;
    let count = usize::try_from(count).unwrap_or(usize::MAX);
    if count == 0 || count > MAX_RARITIES {
        return Err(format!("the contract holds {count} rarities"));
    }
    let listed = futures::future::try_join_all((0..count).map(|index| {
        let rpc = &rpc;
        async move {
            let row = call(
                rpc,
                network,
                "rarity",
                &raritiesCall {
                    index: U256::from(index),
                },
            )
            .await?;
            if row.name.is_empty() || row.name.chars().count() > NAME_MAX {
                return Err(format!("the contract holds a malformed rarity at {index}"));
            }
            Ok::<_, String>((row.name, row.maxSupply.to_string(), row.price.to_string()))
        }
    }))
    .await?;
    let mut rarities =
        futures::future::try_join_all(listed.into_iter().map(|(name, max_supply, usd)| {
            let rpc = &rpc;
            async move {
                let oracle = call(
                    rpc,
                    network,
                    &format!("oracle read of {name}"),
                    &getRarityByNameCall {
                        rarity: name.clone(),
                    },
                )
                .await?;
                if oracle.name != name {
                    return Err(format!("the oracle answered another rarity for {name}"));
                }
                Ok(Rarity {
                    id: name.clone(),
                    name,
                    price: usd.clone(),
                    max_supply,
                    prices: Prices {
                        mana: oracle.price.to_string(),
                        usd,
                    },
                })
            }
        }))
        .await?;
    rarities.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rarities)
}
