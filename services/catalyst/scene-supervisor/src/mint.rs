//! The mint endpoint client (`multiplayer-hosting-channels.md`, "Mint endpoint").
//!
//! Every request re-reads the projected token (audience `multiplayer-hosting-mint`) and has a
//! 10 s deadline. Error handling follows the contract's table; what it leaves open:
//! a timeout, a connection error and any other 5xx are retried like `503`, any other 4xx and
//! a `200` that breaks the response contract are fatal. Credentials are never logged.
//! `stale-engine` is retried up to 5 times, 5 s apart, re-reading the count each time,
//! because the pod status can lag the kubelet after an engine restart.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::metrics;
use crate::protocol::Grant;

pub const MAX_RESPONSE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    RoomAdapter,
    StorageDelegation,
    CreditsDelegation,
    PulseGrant,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    v: u8,
    want: &'a [Kind],
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_address: Option<&'a str>,
    engine_start: u64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Credits {
    pub assignment: String,
    pub delegation: String,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Minted {
    #[serde(default)]
    pub v: Option<u64>,
    pub scene_id: String,
    pub room_adapter: Option<String>,
    pub storage_delegation: Option<String>,
    pub credits_delegation: Option<Credits>,
    pub pulse_grant: Option<Grant>,
    /// The `engineStart` the controller accepted.
    #[serde(skip)]
    pub engine_start: u64,
}

/// A mint that will not succeed by retrying.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum MintError {
    /// Exit 78: the controller refuses this pod, or the answer breaks the contract.
    #[error("mint refused: {0}")]
    Fatal(String),
    /// `409 superseded`: send `remove-scene` and exit 0.
    #[error("the scene's entity is no longer active")]
    Superseded,
}

/// Timings; the defaults are the contract's.
#[derive(Clone, Debug)]
pub struct Policy {
    pub deadline: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Bound on a `Retry-After`, so a bad header cannot park the pod.
    pub retry_after_max: Duration,
    /// `stale-engine` retries, each after `stale_engine_delay` and with the count re-read:
    /// the pod status can lag the kubelet after an engine restart.
    pub stale_engine_retries: u32,
    pub stale_engine_delay: Duration,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            deadline: Duration::from_secs(10),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            retry_after_max: Duration::from_secs(300),
            stale_engine_retries: 5,
            stale_engine_delay: Duration::from_secs(5),
        }
    }
}

impl Policy {
    /// Full jitter: uniform in `[0, min(max, min * 2^attempt)]`.
    pub fn backoff(&self, attempt: u32) -> Duration {
        let cap = self
            .backoff_min
            .saturating_mul(1u32.checked_shl(attempt.min(20)).unwrap_or(u32::MAX))
            .min(self.backoff_max);
        let millis = u64::try_from(cap.as_millis()).unwrap_or(u64::MAX);
        Duration::from_millis(random_u64() % millis.saturating_add(1))
    }
}

fn random_u64() -> u64 {
    getrandom::u64().unwrap_or(0)
}

#[derive(Clone)]
pub struct MintClient {
    http: reqwest::Client,
    url: url::Url,
    token_path: PathBuf,
    policy: Policy,
}

enum Attempt {
    Done(Minted),
    Fail(MintError),
    /// Wait this long, then try again.
    Retry(Duration),
    Unauthenticated,
    StaleEngine,
}

impl MintClient {
    pub fn new(url: url::Url, token_path: PathBuf, policy: Policy) -> anyhow::Result<Self> {
        // in-cluster calls that carry a token never go through a proxy
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            url,
            token_path,
            policy,
        })
    }

    /// Mints `want`, retrying transient failures until it succeeds or fails for good.
    /// `engine_start` is read again before every attempt.
    pub async fn mint(
        &self,
        purpose: &'static str,
        want: &[Kind],
        engine_address: Option<&str>,
        engine_start: &(dyn Fn() -> u64 + Send + Sync),
    ) -> Result<Minted, MintError> {
        let mut backoff_attempt = 0u32;
        let mut retried_unauthenticated = false;
        let mut stale_retries = 0u32;
        loop {
            let start = engine_start();
            let attempt = self
                .attempt(want, engine_address, start, &mut backoff_attempt)
                .await;
            match attempt {
                Attempt::Done(mut minted) => {
                    minted.engine_start = start;
                    metrics::mint_response(purpose, "ok");
                    return Ok(minted);
                }
                Attempt::Fail(error) => {
                    metrics::mint_response(
                        purpose,
                        if error == MintError::Superseded {
                            "superseded"
                        } else {
                            "fatal"
                        },
                    );
                    return Err(error);
                }
                Attempt::Retry(wait) => {
                    metrics::mint_response(purpose, "retry");
                    tokio::time::sleep(wait).await;
                }
                Attempt::Unauthenticated if !retried_unauthenticated => {
                    metrics::mint_response(purpose, "unauthenticated");
                    retried_unauthenticated = true;
                }
                Attempt::StaleEngine if stale_retries < self.policy.stale_engine_retries => {
                    metrics::mint_response(purpose, "stale_engine");
                    stale_retries += 1;
                    tokio::time::sleep(self.policy.stale_engine_delay).await;
                }
                Attempt::Unauthenticated => {
                    metrics::mint_response(purpose, "fatal");
                    return Err(MintError::Fatal("401 unauthenticated twice".into()));
                }
                Attempt::StaleEngine => {
                    metrics::mint_response(purpose, "fatal");
                    return Err(MintError::Fatal(format!(
                        "403 stale-engine after {stale_retries} retries"
                    )));
                }
            }
        }
    }

    async fn attempt(
        &self,
        want: &[Kind],
        engine_address: Option<&str>,
        engine_start: u64,
        backoff_attempt: &mut u32,
    ) -> Attempt {
        let mut transient = |why: String| {
            tracing::warn!(reason = %why, "mint failed; retrying");
            let wait = self.policy.backoff(*backoff_attempt);
            *backoff_attempt = backoff_attempt.saturating_add(1);
            Attempt::Retry(wait)
        };
        let token = match std::fs::read_to_string(&self.token_path) {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            // the kubelet writes it before the container starts; a gap is a rotation in progress
            Ok(_) => return transient("the mint token file is empty".into()),
            Err(e) => return transient(format!("reading the mint token: {e}")),
        };
        let body = Request {
            v: 1,
            want,
            engine_address,
            engine_start,
        };
        let sent = self
            .http
            .post(self.url.clone())
            .bearer_auth(token)
            .json(&body)
            .timeout(self.policy.deadline)
            .send()
            .await;
        let mut response = match sent {
            Ok(response) => response,
            Err(e) => return transient(format!("mint request: {}", without_url(&e))),
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let body = match read_capped(&mut response).await {
            Ok(body) => body,
            Err(why) if status == 200 => {
                return Attempt::Fail(MintError::Fatal(format!("response body: {why}")));
            }
            Err(_) => Vec::new(),
        };
        if status == 200 {
            return match serde_json::from_slice::<Minted>(&body) {
                Ok(minted) => match check_fields(&minted, want) {
                    Ok(()) => Attempt::Done(minted),
                    Err(why) => Attempt::Fail(MintError::Fatal(why)),
                },
                // serde's message can quote a credential; keep only where it failed
                Err(e) => Attempt::Fail(MintError::Fatal(format!(
                    "response is not the contract's JSON ({:?} at line {} column {})",
                    e.classify(),
                    e.line(),
                    e.column()
                ))),
            };
        }
        let code = serde_json::from_slice::<serde_json::Value>(&body)
            .ok()
            .and_then(|v| v.get("error")?.as_str().map(crate::protocol::sanitize))
            .unwrap_or_default();
        match (status, code.as_str()) {
            (401, _) => {
                tracing::warn!("mint answered 401; re-reading the token");
                Attempt::Unauthenticated
            }
            (403, "stale-engine") => {
                tracing::warn!(engine_start, "mint answered stale-engine");
                Attempt::StaleEngine
            }
            (409, "superseded") => Attempt::Fail(MintError::Superseded),
            (429, _) => {
                let wait = retry_after
                    .map(Duration::from_secs)
                    .map(|wait| wait.min(self.policy.retry_after_max))
                    .unwrap_or_else(|| self.policy.backoff(*backoff_attempt));
                tracing::warn!(wait_ms = wait.as_millis(), "mint rate limited");
                Attempt::Retry(wait)
            }
            (500..=599, _) => transient(format!("{status} {code}")),
            _ => Attempt::Fail(MintError::Fatal(format!("{status} {code}"))),
        }
    }
}

/// Every asked field is present; `v`, when sent, is 1.
fn check_fields(minted: &Minted, want: &[Kind]) -> Result<(), String> {
    if minted.v.is_some_and(|v| v != 1) {
        return Err("unsupported response version".into());
    }
    for kind in want {
        let present = match kind {
            Kind::RoomAdapter => minted.room_adapter.is_some(),
            Kind::StorageDelegation => minted.storage_delegation.is_some(),
            Kind::CreditsDelegation => minted.credits_delegation.is_some(),
            Kind::PulseGrant => minted.pulse_grant.is_some(),
        };
        if !present {
            return Err(format!("response lacks {kind:?}"));
        }
    }
    Ok(())
}

async fn read_capped(response: &mut reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err("over 64 KiB".into());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(body),
            Err(e) => return Err(without_url(&e)),
        }
    }
}

fn without_url(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else {
        "transport"
    };
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(url.as_str(), "<mint url>");
    }
    format!("{kind}: {text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_full_jitter_under_the_cap() {
        let policy = Policy::default();
        for attempt in 0..40 {
            let cap = Duration::from_secs(1u64 << attempt.min(5)).min(Duration::from_secs(30));
            for _ in 0..20 {
                assert!(policy.backoff(attempt) <= cap);
            }
        }
    }

    #[test]
    fn asked_fields_must_be_present() {
        let minted = Minted {
            scene_id: "h".into(),
            room_adapter: Some("livekit:wss://x?access_token=t".into()),
            ..Default::default()
        };
        assert!(check_fields(&minted, &[Kind::RoomAdapter]).is_ok());
        assert!(check_fields(&minted, &[Kind::RoomAdapter, Kind::StorageDelegation]).is_err());
        let v2 = Minted {
            v: Some(2),
            ..minted
        };
        assert!(check_fields(&v2, &[Kind::RoomAdapter]).is_err());
    }

    #[test]
    fn request_has_the_contract_shape() {
        let body = Request {
            v: 1,
            want: &[Kind::RoomAdapter, Kind::PulseGrant],
            engine_address: Some("0xab"),
            engine_start: 2,
        };
        assert_eq!(
            serde_json::to_value(&body).unwrap(),
            serde_json::json!({"v": 1, "want": ["room-adapter", "pulse-grant"], "engineAddress": "0xab", "engineStart": 2})
        );
    }
}
