//! The mint endpoint client (`multiplayer-channels.md`, "Mint endpoint").
//!
//! Every request re-reads the projected token (audience `multiplayer-mint`) and has a
//! 10 s deadline. Error handling follows the contract's table; what it leaves open:
//! a timeout, a connection error and any other 5xx are retried like `503` (whose `Retry-After`
//! is honoured like `429`'s), any other 4xx and a `200` that breaks the response contract are fatal. Credentials are never logged.
//! `409 stale-engine` is retried up to 5 times, 5 s apart, re-reading the count each time,
//! because the pod status can lag the kubelet after an engine restart. When the refusal names
//! `expectedEngineStart` above the local count (an engine run that never said `starting`),
//! that count is adopted, persisted and retried at once; a lower one is never adopted.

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
    /// With the controller's `expectedEngineStart`, when it sent one.
    StaleEngine(Option<u64>),
}

/// The `engineStart` a mint sends, and the controller's correction of it.
pub trait EngineStart: Send + Sync {
    fn read(&self) -> u64;
    /// Adopts `expected` when it is ahead of the local count; true when adopted.
    fn adopt(&self, expected: u64) -> bool;
}

enum ReadError {
    TooLarge,
    Transport(String),
}

impl MintClient {
    pub fn new(url: url::Url, token_path: PathBuf, policy: Policy) -> anyhow::Result<Self> {
        Ok(Self {
            http: crate::http_client()?,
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
        engine_start: &dyn EngineStart,
    ) -> Result<Minted, MintError> {
        let mut backoff_attempt = 0u32;
        let mut retried_unauthenticated = false;
        let mut stale_retries = 0u32;
        loop {
            let start = engine_start.read();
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
                Attempt::StaleEngine(expected)
                    if stale_retries < self.policy.stale_engine_retries =>
                {
                    metrics::mint_response(purpose, "stale_engine");
                    stale_retries += 1;
                    // a count the controller is ahead of was missed (an engine run that never
                    // said `starting`): adopt it and retry at once; otherwise the pod status lags
                    if expected.is_some_and(|n| engine_start.adopt(n)) {
                        tracing::warn!(?expected, "adopted the controller's engine start count");
                    } else {
                        tokio::time::sleep(self.policy.stale_engine_delay).await;
                    }
                }
                Attempt::Unauthenticated => {
                    metrics::mint_response(purpose, "fatal");
                    return Err(MintError::Fatal("401 unauthenticated twice".into()));
                }
                Attempt::StaleEngine(_) => {
                    metrics::mint_response(purpose, "fatal");
                    return Err(MintError::Fatal(format!(
                        "409 stale-engine after {stale_retries} retries"
                    )));
                }
            }
        }
    }

    fn transient(&self, backoff_attempt: &mut u32, why: String) -> Attempt {
        tracing::warn!(reason = %why, "mint failed; retrying");
        let wait = self.policy.backoff(*backoff_attempt);
        *backoff_attempt = backoff_attempt.saturating_add(1);
        Attempt::Retry(wait)
    }

    async fn attempt(
        &self,
        want: &[Kind],
        engine_address: Option<&str>,
        engine_start: u64,
        backoff_attempt: &mut u32,
    ) -> Attempt {
        let token = match std::fs::read_to_string(&self.token_path) {
            Ok(token) if !token.trim().is_empty() => token.trim().to_owned(),
            // the kubelet writes it before the container starts; a gap is a rotation in progress
            Ok(_) => return self.transient(backoff_attempt, "the mint token file is empty".into()),
            Err(e) => {
                return self.transient(backoff_attempt, format!("reading the mint token: {e}"));
            }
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
            Err(e) => {
                return self.transient(
                    backoff_attempt,
                    format!("mint request: {}", without_url(&e)),
                );
            }
        };
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok());
        let body = match read_capped(&mut response).await {
            Ok(body) => body,
            Err(ReadError::TooLarge) => {
                return Attempt::Fail(MintError::Fatal(format!("{status} response over 64 KiB")));
            }
            Err(ReadError::Transport(why)) => {
                return self.transient(
                    backoff_attempt,
                    format!("reading the {status} response: {why}"),
                );
            }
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
        let error = serde_json::from_slice::<serde_json::Value>(&body).ok();
        let code = error
            .as_ref()
            .and_then(|v| v.get("error")?.as_str().map(crate::protocol::sanitize))
            .unwrap_or_default();
        match (status, code.as_str()) {
            (401, _) => {
                tracing::warn!("mint answered 401; re-reading the token");
                Attempt::Unauthenticated
            }
            (409, "stale-engine") => {
                let expected = error
                    .as_ref()
                    .and_then(|v| v.get("expectedEngineStart")?.as_u64());
                tracing::warn!(engine_start, ?expected, "mint answered stale-engine");
                Attempt::StaleEngine(expected)
            }
            (409, "superseded") => Attempt::Fail(MintError::Superseded),
            // `terminating` includes a pod held for the failure cooldown: exiting 78 again is
            // what the contract asks, and the kubelet's back-off spaces the retries
            (403, "not-assigned" | "image-not-pinned") | (409, "terminating") => {
                Attempt::Fail(MintError::Fatal(format!("{status} {code}")))
            }
            (429 | 503, _) if status == 429 || retry_after.is_some() => {
                let wait = match retry_after {
                    Some(seconds) => Duration::from_secs(seconds)
                        .max(self.policy.backoff_min)
                        .min(self.policy.retry_after_max),
                    None => {
                        let wait = self.policy.backoff(*backoff_attempt);
                        *backoff_attempt = backoff_attempt.saturating_add(1);
                        wait
                    }
                };
                tracing::warn!(
                    status,
                    wait_ms = wait.as_millis(),
                    "mint asked to retry later"
                );
                Attempt::Retry(wait)
            }
            (500..=599, _) => self.transient(backoff_attempt, format!("{status} {code}")),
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

async fn read_capped(response: &mut reqwest::Response) -> Result<Vec<u8>, ReadError> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err(ReadError::TooLarge);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(body),
            Err(e) => return Err(ReadError::Transport(without_url(&e))),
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

    struct Fixed(u64);

    impl EngineStart for Fixed {
        fn read(&self) -> u64 {
            self.0
        }

        fn adopt(&self, _: u64) -> bool {
            false
        }
    }

    /// Serves one raw HTTP response per connection, in order.
    async fn raw_server(
        responses: Vec<&'static str>,
    ) -> (url::Url, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = served.clone();
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let _ = socket.read(&mut buf).await;
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = socket.write_all(response.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (format!("http://{addr}/mint").parse().unwrap(), served)
    }

    fn client(url: url::Url) -> MintClient {
        let token = std::env::temp_dir().join(format!("mint-token-{}", uuid::Uuid::new_v4()));
        std::fs::write(&token, "t").unwrap();
        let policy = Policy {
            deadline: Duration::from_secs(2),
            backoff_min: Duration::from_millis(10),
            backoff_max: Duration::from_millis(20),
            ..Policy::default()
        };
        MintClient::new(url, token, policy).unwrap()
    }

    const OK: &str = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 39\r\nconnection: close\r\n\r\n{\"v\":1,\"sceneId\":\"h\",\"roomAdapter\":\"a\"}";

    #[tokio::test]
    async fn a_200_cut_short_is_retried() {
        let truncated = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 500\r\nconnection: close\r\n\r\n{\"v\":1";
        let (url, served) = raw_server(vec![truncated, OK]).await;
        let minted = client(url)
            .mint("test", &[Kind::RoomAdapter], None, &Fixed(0))
            .await
            .unwrap();
        assert_eq!(minted.room_adapter.as_deref(), Some("a"));
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_oversized_200_is_fatal() {
        let big: &'static str = Box::leak(
            format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {n}\r\nconnection: close\r\n\r\n{}",
                "x".repeat(MAX_RESPONSE_BYTES + 1),
                n = MAX_RESPONSE_BYTES + 1
            )
            .into_boxed_str(),
        );
        let (url, _) = raw_server(vec![big]).await;
        let result = client(url)
            .mint("test", &[Kind::RoomAdapter], None, &Fixed(0))
            .await;
        assert!(matches!(result, Err(MintError::Fatal(_))));
    }

    #[tokio::test]
    async fn retry_after_zero_waits_at_least_the_minimum_backoff() {
        let limited = "HTTP/1.1 429 Too Many Requests\r\nretry-after: 0\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        let (url, served) = raw_server(vec![limited, limited, OK]).await;
        let mut client = client(url);
        client.policy.backoff_min = Duration::from_millis(150);
        client.policy.backoff_max = Duration::from_millis(150);
        let started = std::time::Instant::now();
        client
            .mint("test", &[Kind::RoomAdapter], None, &Fixed(0))
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_millis(300));
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_503_with_retry_after_waits_as_asked() {
        let unavailable = "HTTP/1.1 503 Service Unavailable\r\nretry-after: 1\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
        let (url, served) = raw_server(vec![unavailable, OK]).await;
        // the jittered backoff a 503 without the header gets is at most 20 ms here
        let started = std::time::Instant::now();
        client(url)
            .mint("test", &[Kind::RoomAdapter], None, &Fixed(0))
            .await
            .unwrap();
        assert!(started.elapsed() >= Duration::from_secs(1));
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 2);
    }
}
