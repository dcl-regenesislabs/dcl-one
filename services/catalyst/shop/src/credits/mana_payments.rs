//! The MANA payment verification behind the top-up (`handlers::topup`):
//! whether a transaction paid MANA to the relayer, and when. The old crate
//! reached the economy service over HTTP with
//! `CATALYRST_ECONOMY_ADMIN_TOKEN` (`/v1/payments/verify`); here
//! [`ManaPayments`] is a module call into `treasury::payments`, invoked with
//! the economy bearer the process holds, so its own authorization check runs
//! unchanged, and a test hands in a fake. Without an economy admin token the
//! top-up answers 501.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::IntoResponse;
use serde_json::Value;

use super::errors::ApiError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManaPaymentVerification {
    Pending,
    Reverted,
    NoPayment,
    Confirmed {
        from: String,
        to: String,
        value_wei: String,
        block: TransferBlock,
    },
}

/// Where a confirmed payment was mined, as of the verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferBlock {
    pub number: u64,
    /// Unix seconds.
    pub timestamp: i64,
    /// Blocks mined on top of it.
    pub confirmations: u64,
}

pub fn parse_verification(v: &Value) -> Result<ManaPaymentVerification, ApiError> {
    match v.get("status").and_then(|s| s.as_str()) {
        Some("pending") => Ok(ManaPaymentVerification::Pending),
        Some("reverted") => Ok(ManaPaymentVerification::Reverted),
        Some("no_payment") => Ok(ManaPaymentVerification::NoPayment),
        Some("confirmed") => {
            let field = |name: &str| {
                v.get(name)
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_lowercase())
                    .ok_or_else(|| {
                        ApiError::Internal(format!(
                            "economy verify 'confirmed' response missing {name}"
                        ))
                    })
            };
            let number = |name: &str| {
                v.get(name).and_then(Value::as_i64).ok_or_else(|| {
                    ApiError::Internal(format!(
                        "economy verify 'confirmed' response missing {name}"
                    ))
                })
            };
            Ok(ManaPaymentVerification::Confirmed {
                from: field("from")?,
                to: field("to")?,
                value_wei: field("valueWei")?,
                block: TransferBlock {
                    number: u64::try_from(number("blockNumber")?).unwrap_or(0),
                    timestamp: number("blockTimestamp")?,
                    confirmations: u64::try_from(number("confirmations")?).unwrap_or(0),
                },
            })
        }
        other => Err(ApiError::Internal(format!(
            "economy verify returned unknown status {other:?}"
        ))),
    }
}

#[async_trait]
pub trait ManaPayments: Send + Sync {
    async fn verify_mana_payment(&self, tx_hash: &str)
    -> Result<ManaPaymentVerification, ApiError>;
}

/// The in-process economy module.
pub struct EconomyPayments {
    state: Arc<crate::evm::State>,
}

impl EconomyPayments {
    pub fn new(state: Arc<crate::evm::State>) -> Self {
        Self { state }
    }

    fn token(&self) -> Option<&str> {
        self.state
            .settings
            .admin_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
    }

    fn headers(&self) -> Result<HeaderMap, ApiError> {
        let token = self.token().ok_or_else(|| {
            ApiError::not_implemented(
                "MANA top-ups are disabled (CATALYRST_ECONOMY_ADMIN_TOKEN unset)",
            )
        })?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                ApiError::Internal("economy admin token is not a header value".into())
            })?,
        );
        Ok(headers)
    }

    fn status_and_message(e: crate::evm::errors::ApiError) -> (u16, String) {
        let message = e.to_string();
        let status = e.into_response().status().as_u16();
        (status, message)
    }
}

#[async_trait]
impl ManaPayments for EconomyPayments {
    async fn verify_mana_payment(
        &self,
        tx_hash: &str,
    ) -> Result<ManaPaymentVerification, ApiError> {
        let headers = self.headers()?;
        let body = crate::treasury::payments::VerifyBody {
            tx_hash: tx_hash.to_string(),
        };
        match crate::treasury::payments::verify(State(self.state.clone()), headers, Ok(Json(body)))
            .await
        {
            Ok(Json(v)) => parse_verification(&v),
            Err(e) => {
                let (code, msg) = Self::status_and_message(e);
                if code == 400 {
                    return Err(ApiError::bad_request(format!(
                        "economy rejected the txHash: {msg}"
                    )));
                }
                Err(ApiError::Internal(format!(
                    "economy verify status {code}: {msg}"
                )))
            }
        }
    }
}

/// No economy state in this process (tests, or a node built without the
/// data plane): every verification says the top-up is off.
pub struct NoPayments;

#[async_trait]
impl ManaPayments for NoPayments {
    async fn verify_mana_payment(
        &self,
        _tx_hash: &str,
    ) -> Result<ManaPaymentVerification, ApiError> {
        Err(ApiError::not_implemented(
            "MANA top-ups are disabled (CATALYRST_ECONOMY_ADMIN_TOKEN unset)",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_every_documented_status() {
        assert_eq!(
            parse_verification(&json!({"status": "pending"})).unwrap(),
            ManaPaymentVerification::Pending
        );
        assert_eq!(
            parse_verification(&json!({"status": "reverted"})).unwrap(),
            ManaPaymentVerification::Reverted
        );
        assert_eq!(
            parse_verification(&json!({"status": "no_payment", "valueWei": "0"})).unwrap(),
            ManaPaymentVerification::NoPayment
        );
        assert_eq!(
            parse_verification(&json!({
                "status": "confirmed",
                "from": "0xAAAA567890123456789012345678901234567890",
                "to": "0xbbbb567890123456789012345678901234567890",
                "valueWei": "2500000000000000000",
                "blockNumber": 100,
                "blockTimestamp": 1_700_000_000,
                "confirmations": 12,
            }))
            .unwrap(),
            ManaPaymentVerification::Confirmed {
                from: "0xaaaa567890123456789012345678901234567890".into(),
                to: "0xbbbb567890123456789012345678901234567890".into(),
                value_wei: "2500000000000000000".into(),
                block: TransferBlock {
                    number: 100,
                    timestamp: 1_700_000_000,
                    confirmations: 12,
                },
            }
        );
        assert!(
            parse_verification(&json!({
                "status": "confirmed",
                "from": "0xaaaa567890123456789012345678901234567890",
                "to": "0xbbbb567890123456789012345678901234567890",
                "valueWei": "1",
            }))
            .is_err(),
            "a confirmation without its block is refused"
        );
    }

    #[test]
    fn rejects_unknown_or_incomplete_shapes() {
        assert!(parse_verification(&json!({"status": "???"})).is_err());
        assert!(parse_verification(&json!({})).is_err());
        assert!(parse_verification(&json!({"status": "confirmed"})).is_err());
        assert!(
            parse_verification(&json!({"status": "confirmed", "from": "0x1", "to": "0x2"}))
                .is_err()
        );
    }
}
