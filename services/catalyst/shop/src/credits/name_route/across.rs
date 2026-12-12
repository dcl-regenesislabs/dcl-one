// from: credits-server@ca28818:src/logic/cross-chain-routes/across-component.ts (buildEthereumActions, requestSwapApproval)
//! Across's `POST {CREDITS_NAME_ROUTE_ACROSS_API_URL}/swap/approval`: an
//! exact-output quote of the NAME price in Ethereum MANA, paid in Polygon MANA
//! by our executor, with the three Ethereum actions the route must run
//! (`approve`, `register`, the leftover sweep to our recovery address). The
//! answer is only a proposal: [`super::route::check`] decides what is signed.
//! One request per route, never reused across names or accounts, bounded by a
//! timeout; neither the answer's body nor its URL is logged.

use std::time::Duration;

use alloy_primitives::{Address, U256};
use async_trait::async_trait;
use serde_json::{Value, json};

use super::route::{NAME_PRICE_WEI, Pins};
use crate::http::Outbound;

/// Across's public API (upstream's `ACROSS_API_URL`; the mirror posture's
/// `CREDITS_NAME_ROUTE_ACROSS_API_URL`).
pub const DEFAULT_API_URL: &str = "https://app.across.to/api";
/// Upstream's placeholder integrator id; it does not affect routing.
pub const DEFAULT_INTEGRATOR_ID: &str = "0xdc1d";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// What one quote is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuoteRequest {
    pub executor: Address,
    pub recovery: Address,
    pub name: String,
    pub beneficiary: Address,
}

/// The parts of an answer the node reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    pub id: String,
    pub to: Address,
    pub chain_id: u64,
    pub data: Vec<u8>,
    /// Unix seconds; `None` when Across names none.
    pub expires_at: Option<u64>,
    /// Seconds.
    pub expected_fill_time: u64,
}

#[async_trait]
pub trait Quotes: Send + Sync {
    /// `Err(reason)` makes the route unavailable; the reason never holds a URL
    /// or the answer's body.
    async fn swap_approval(&self, pins: &Pins, request: &QuoteRequest) -> Result<Quote, String>;
}

/// The request's query, as upstream sends it.
pub fn query(
    pins: &Pins,
    request: &QuoteRequest,
    integrator_id: &str,
) -> Vec<(&'static str, String)> {
    vec![
        ("tradeType", "exactOutput".to_string()),
        ("amount", NAME_PRICE_WEI.to_string()),
        ("inputToken", format!("{:#x}", pins.swap_token)),
        ("outputToken", format!("{:#x}", pins.ethereum_mana)),
        ("originChainId", pins.origin_chain_id.to_string()),
        ("destinationChainId", pins.destination_chain_id.to_string()),
        ("depositor", format!("{:#x}", request.executor)),
        ("recipient", format!("{:#x}", request.recovery)),
        ("refundAddress", format!("{:#x}", request.recovery)),
        ("slippage", "auto".to_string()),
        ("integratorId", integrator_id.to_string()),
    ]
}

/// The request's body: the three Ethereum actions, as upstream builds them.
pub fn actions(pins: &Pins, request: &QuoteRequest) -> Value {
    let mana = format!("{:#x}", pins.ethereum_mana);
    let controller = format!("{:#x}", pins.controller);
    json!({
        "actions": [
            {
                "target": mana,
                "functionSignature": "function approve(address spender, uint256 value)",
                "args": [
                    { "value": controller, "populateDynamically": false },
                    { "value": NAME_PRICE_WEI.to_string(), "populateDynamically": false }
                ],
                "value": "0",
                "isNativeTransfer": false
            },
            {
                "target": controller,
                "functionSignature": "function register(string name, address beneficiary)",
                "args": [
                    { "value": request.name, "populateDynamically": false },
                    { "value": format!("{:#x}", request.beneficiary), "populateDynamically": false }
                ],
                "value": "0",
                "isNativeTransfer": false
            },
            {
                "target": mana,
                "functionSignature": "function transfer(address to, uint256 value)",
                "args": [
                    { "value": format!("{:#x}", request.recovery), "populateDynamically": false },
                    { "value": "0", "populateDynamically": true, "balanceSourceToken": mana }
                ],
                "value": "0",
                "isNativeTransfer": false
            }
        ]
    })
}

/// Reads the answer's `id`, `swapTx`, `quoteExpiryTimestamp` and
/// `expectedFillTime`; anything missing or malformed refuses.
pub fn parse(answer: &Value) -> Result<Quote, String> {
    let id = answer
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .ok_or("the answer has no quote id")?
        .to_string();
    let tx = answer.get("swapTx").ok_or("the answer has no swapTx")?;
    let to = tx
        .get("to")
        .and_then(Value::as_str)
        .and_then(|to| to.parse::<Address>().ok())
        .ok_or("the answer's swapTx has no target")?;
    let chain_id = tx
        .get("chainId")
        .and_then(Value::as_u64)
        .ok_or("the answer's swapTx has no chain")?;
    let data = tx
        .get("data")
        .and_then(Value::as_str)
        .and_then(|data| data.strip_prefix("0x"))
        .and_then(|data| hex::decode(data).ok())
        .ok_or("the answer's swapTx has no calldata")?;
    let value = match tx.get("value") {
        None | Some(Value::Null) => U256::ZERO,
        Some(Value::String(v)) => v
            .parse::<U256>()
            .map_err(|_| "the answer's swapTx value is not a number")?,
        Some(_) => return Err("the answer's swapTx value is not a number".to_string()),
    };
    if value != U256::ZERO {
        return Err("the answer's swapTx carries native value".to_string());
    }
    Ok(Quote {
        id,
        to,
        chain_id,
        data,
        expires_at: answer.get("quoteExpiryTimestamp").and_then(Value::as_u64),
        expected_fill_time: answer
            .get("expectedFillTime")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

/// The API over the node's outbound client.
pub struct AcrossApi {
    http: Outbound,
    base_url: String,
    integrator_id: String,
    timeout: Duration,
}

impl AcrossApi {
    pub fn new(http: Outbound, base_url: &str, integrator_id: &str, timeout: Duration) -> Self {
        Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            integrator_id: integrator_id.to_string(),
            timeout,
        }
    }
}

#[async_trait]
impl Quotes for AcrossApi {
    async fn swap_approval(&self, pins: &Pins, request: &QuoteRequest) -> Result<Quote, String> {
        let mut url = url::Url::parse(&format!("{}/swap/approval", self.base_url))
            .map_err(|_| "the Across API URL does not parse".to_string())?;
        url.query_pairs_mut()
            .extend_pairs(query(pins, request, &self.integrator_id));
        let response = self
            .http
            .post(url)
            .timeout(self.timeout)
            .json(&actions(pins, request))
            .send()
            .await
            .map_err(|_| "Across could not be reached".to_string())?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("Across answered {}", status.as_u16()));
        }
        let answer: Value = response
            .json()
            .await
            .map_err(|_| "Across's answer is not JSON".to_string())?;
        parse(&answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credits::name_route::route::POLYGON_TO_ETHEREUM;

    #[test]
    fn the_recorded_answer_parses() {
        let quote = parse(&super::super::route_tests::recorded()).unwrap();
        assert_eq!(quote.id, "n8vjs-1797100639233-c20348537bf7");
        assert_eq!(quote.to, POLYGON_TO_ETHEREUM.periphery);
        assert_eq!(quote.chain_id, 137);
        assert_eq!(quote.data, super::super::route_tests::recorded_data());
        assert_eq!(quote.expires_at, Some(1797100700));
        assert_eq!(quote.expected_fill_time, 8);
    }

    #[test]
    fn an_answer_without_a_part_or_with_value_is_refused() {
        let recorded = super::super::route_tests::recorded();
        for (path, replacement) in [
            ("/id", Value::Null),
            ("/swapTx/to", json!("nope")),
            ("/swapTx/chainId", json!("137")),
            ("/swapTx/data", json!("0xzz")),
        ] {
            let mut answer = recorded.clone();
            *answer.pointer_mut(path).unwrap_or_else(|| panic!("{path}")) = replacement;
            assert!(parse(&answer).is_err(), "{path}");
        }
        let mut valued = recorded.clone();
        valued["swapTx"]["value"] = json!("1");
        assert!(parse(&valued).is_err(), "value");
        valued["swapTx"]["value"] = json!("0");
        assert!(parse(&valued).is_ok(), "no value");
    }

    #[test]
    fn the_request_is_upstreams() {
        let request = QuoteRequest {
            executor: Address::repeat_byte(0xe1),
            recovery: Address::repeat_byte(0xec),
            name: "dclonefixture1".to_string(),
            beneficiary: Address::repeat_byte(0xbe),
        };
        let query = query(&POLYGON_TO_ETHEREUM, &request, DEFAULT_INTEGRATOR_ID);
        let get = |k: &str| {
            query
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(get("tradeType"), Some("exactOutput"));
        assert_eq!(get("amount"), Some("100000000000000000000"));
        assert_eq!(
            get("depositor"),
            Some(format!("{:#x}", request.executor).as_str())
        );
        assert_eq!(
            get("recipient"),
            Some(format!("{:#x}", request.recovery).as_str())
        );
        assert_eq!(get("originChainId"), Some("137"));
        assert_eq!(get("destinationChainId"), Some("1"));
        let body = actions(&POLYGON_TO_ETHEREUM, &request);
        assert_eq!(body["actions"][1]["args"][0]["value"], "dclonefixture1");
        assert_eq!(body["actions"][2]["args"][1]["populateDynamically"], true);
    }
}
