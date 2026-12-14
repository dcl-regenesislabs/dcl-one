//! The OpenZeppelin Relayer API: submit, poll the status until a hash
//! is broadcast, cancel on the status-check budget. Every call goes through
//! the shared guarded client; the API key travels as a bearer and is never
//! logged.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alloy_primitives::Address;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::errors::ApiError;
use super::transaction::TransactionData;
use crate::http::{Outbound, SendError, read_body_capped};

const CANCEL_REQUEST_TIMEOUT: Duration = Duration::from_millis(5000);
const OZ_BODY_CAP: usize = 256 * 1024;
const ACCOUNTS_REQUEST_TIMEOUT: Duration = Duration::from_millis(5000);
/// Bounds one whole read of the relayer accounts, every page included.
const ACCOUNTS_READ_DEADLINE: Duration = Duration::from_secs(20);
/// How long a request waits for the first read of the relayer accounts before it is answered
/// as unavailable.
pub const ACCOUNTS_FIRST_WAIT: Duration = Duration::from_secs(5);
/// Relayers asked for per page; a full page stays well under [`OZ_BODY_CAP`].
const ACCOUNTS_PAGE_SIZE: usize = 50;
/// Pages read before the list is taken as unreadable.
const ACCOUNTS_MAX_PAGES: usize = 40;
/// How long a fetched list of the relayer accounts is reused before it is read again.
const ACCOUNTS_REFRESH: Duration = Duration::from_secs(60 * 60);
/// How long the configured relayer's broadcaster address is reused before it is read again.
const BROADCASTER_REFRESH: Duration = Duration::from_secs(5 * 60);
/// How long a failed read of the broadcaster address is not repeated; requests meanwhile use
/// the last address read, or are refused when none was ever read.
const BROADCASTER_RETRY: Duration = Duration::from_secs(5);
/// How often the background pass ([`Relayer::refresh_accounts`]) runs; a failed read is tried
/// again on the next pass.
pub const ACCOUNTS_RETRY: Duration = Duration::from_secs(30);

const BROADCAST_STATUSES: [&str; 3] = ["submitted", "mined", "confirmed"];
const FAILED_STATUSES: [&str; 3] = ["canceled", "failed", "expired"];

#[derive(Debug, Deserialize)]
struct OzResponse {
    #[serde(default)]
    success: bool,
    #[serde(default)]
    data: Option<OzTransactionData>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OzTransactionData {
    id: String,
    /// `None`: the answer has no `hash` field. `Some(None)`: the relayer says, with an explicit
    /// `null`, that it holds no hash. Only the second is evidence of a transaction never signed.
    #[serde(default, deserialize_with = "present")]
    hash: Option<Option<String>>,
    #[serde(default)]
    status: String,
    #[serde(default)]
    status_reason: Option<String>,
}

impl OzTransactionData {
    fn broadcast_failure(&self) -> Option<ApiError> {
        let tx_hash = crate::types::normalize_tx_hash(self.hash.as_ref()?.as_deref()?)?;
        let reason = self
            .status_reason
            .as_deref()
            .filter(|reason| !reason.is_empty())
            .unwrap_or(&self.status);
        Some(ApiError::BroadcastFailed {
            message: format!("Transaction {}: {reason}", self.status),
            tx_hash,
        })
    }
}

/// A 408 or a 499 can come from a proxy in front of the relayer, which gives one when it timed out
/// or the caller went away, possibly after it forwarded the submission. The status does not say
/// who answered, so, unlike the relayer's other 4xx, neither is taken as proof that no transaction
/// was created: both are read conservatively, as in flight. The upstream forward reads them the
/// same way (`refunds_quota_slot`).
pub(crate) fn a_hop_gave_up(status: u16) -> bool {
    matches!(status, 408 | 499)
}

/// Tells a present field (`Some`, its value possibly `null`) from a missing one (`None`, by the
/// field's `default`), which a plain `Option` cannot.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
struct OzAccounts {
    #[serde(default)]
    data: Option<Vec<OzAccount>>,
    #[serde(default)]
    pagination: Option<OzPagination>,
}

#[derive(Debug, Deserialize)]
struct OzPagination {
    total_items: u64,
}

#[derive(Debug, Deserialize)]
struct OzOneAccount {
    #[serde(default)]
    data: Option<OzAccount>,
}

#[derive(Debug, Deserialize)]
struct OzAccount {
    #[serde(default)]
    address: Option<String>,
    #[serde(default)]
    network_type: Option<String>,
}

impl OzAccount {
    /// The EVM address, if this is an EVM relayer with one. An address that does not parse is
    /// logged and left out.
    fn evm_address(self) -> Option<Address> {
        if self
            .network_type
            .as_deref()
            .is_some_and(|t| !t.eq_ignore_ascii_case("evm"))
        {
            return None;
        }
        let raw = self.address?;
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        raw.parse()
            .inspect_err(|_| tracing::warn!("economy: a relayer account is not an EVM address"))
            .ok()
    }
}

#[derive(Clone)]
struct StoredAccounts {
    /// When [`Relayer::refresh_accounts`] reads the list again.
    until: Instant,
    /// Whether `accounts` came from a complete list read, not only the configured relayer.
    listed: bool,
    /// `None` while neither the list nor the configured relayer's own account was ever read.
    accounts: Option<Arc<HashSet<Address>>>,
}

#[derive(Clone, Copy)]
struct StoredBroadcaster {
    /// The last address read; `None` while no read has succeeded.
    address: Option<Address>,
    /// When a request reads it again.
    until: Instant,
}

pub struct Relayer {
    http: Outbound,
    base_url: String,
    relayer_id: String,
    api_key: String,
    speed: String,
    max_status_checks: u32,
    sleep: Duration,
    /// The last list of every relayer account the API key sees.
    accounts: parking_lot::Mutex<Option<StoredAccounts>>,
    /// Held while the list is read, so concurrent requests wait for one read.
    accounts_read: tokio::sync::Mutex<()>,
    /// [`ACCOUNTS_FIRST_WAIT`] unless set with [`Relayer::with_first_wait`].
    first_wait: Duration,
    /// The configured relayer's broadcaster ([`Relayer::broadcast_address`]).
    broadcaster: parking_lot::Mutex<Option<StoredBroadcaster>>,
    /// Held while the broadcaster is read, so concurrent requests wait for one read.
    broadcaster_read: tokio::sync::Mutex<()>,
}

impl Relayer {
    pub fn new(
        http: Outbound,
        base_url: &str,
        relayer_id: &str,
        api_key: &str,
        speed: &str,
        max_status_checks: u32,
        sleep: Duration,
    ) -> Self {
        Self {
            http,
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            relayer_id: relayer_id.to_string(),
            api_key: api_key.to_string(),
            speed: speed.to_string(),
            max_status_checks,
            sleep,
            accounts: parking_lot::Mutex::new(None),
            accounts_read: tokio::sync::Mutex::new(()),
            first_wait: ACCOUNTS_FIRST_WAIT,
            broadcaster: parking_lot::Mutex::new(None),
            broadcaster_read: tokio::sync::Mutex::new(()),
        }
    }

    /// How long a request waits for the first read of the accounts ([`Relayer::accounts`]).
    pub fn with_first_wait(mut self, first_wait: Duration) -> Self {
        self.first_wait = first_wait;
        self
    }

    /// Every relayer account (`GET /api/v1/relayers`, all pages). Only the first call, before
    /// anything is stored, waits for a read; later ones answer the stored list, which
    /// [`Relayer::refresh_accounts`] keeps current. Concurrent callers share one read. `None` when
    /// nothing is stored within the first wait ([`Relayer::with_first_wait`]), or when no read of
    /// the list or of the configured relayer's own account has succeeded yet.
    pub async fn accounts(&self) -> Option<Arc<HashSet<Address>>> {
        if let Some(stored) = self.accounts.lock().as_ref() {
            return stored.accounts.clone();
        }
        let _ = tokio::time::timeout(
            self.first_wait,
            self.read_accounts_if(|stored| stored.is_none()),
        )
        .await;
        self.accounts
            .lock()
            .as_ref()
            .and_then(|stored| stored.accounts.clone())
    }

    /// The background pass: reads the list when it is missing, failed last time, or would expire
    /// before the next pass.
    pub async fn refresh_accounts(&self) -> Result<(), String> {
        self.read_accounts_if(|stored| {
            stored.is_none_or(|s| s.until <= Instant::now() + ACCOUNTS_RETRY)
        })
        .await
    }

    /// Reads the list when `due` says so. A failed read keeps the last list, or, when none was
    /// read yet, stores only the configured relayer's own account (`GET /api/v1/relayers/{id}`),
    /// or no accounts when that read fails too, so [`Relayer::accounts`] answers `None` rather
    /// than an empty set; either way it is due again on the next pass.
    async fn read_accounts_if(
        &self,
        due: impl Fn(Option<&StoredAccounts>) -> bool,
    ) -> Result<(), String> {
        let _reading = self.accounts_read.lock().await;
        if !due(self.accounts.lock().as_ref()) {
            return Ok(());
        }
        let fetched = self.fetch_accounts().await;
        super::metrics::refresh("relayer_accounts", fetched.is_ok());
        let error = match fetched {
            Ok(accounts) => {
                *self.accounts.lock() = Some(StoredAccounts {
                    until: Instant::now() + ACCOUNTS_REFRESH,
                    listed: true,
                    accounts: Some(Arc::new(accounts)),
                });
                return Ok(());
            }
            Err(e) => e,
        };
        let last = self.accounts.lock().clone();
        let (listed, accounts) = match last {
            Some(last) if last.listed => {
                tracing::warn!(error = %error, "economy: could not read the relayer accounts; the last list stays");
                (true, last.accounts)
            }
            last => {
                let own = self.fetch_own_account().await;
                tracing::error!(
                    error = %error,
                    own_account_read = own.is_ok(),
                    "economy: could not read the relayer accounts; only the configured relayer's own account is refused until a read succeeds"
                );
                let accounts = match own {
                    Ok(own) => Some(Arc::new(own.into_iter().collect())),
                    Err(_) => last.and_then(|l| l.accounts),
                };
                (false, accounts)
            }
        };
        *self.accounts.lock() = Some(StoredAccounts {
            until: Instant::now(),
            listed,
            accounts,
        });
        Err(error)
    }

    async fn fetch_accounts(&self) -> Result<HashSet<Address>, String> {
        tokio::time::timeout(ACCOUNTS_READ_DEADLINE, self.fetch_account_pages())
            .await
            .map_err(|_| "the relayer list took too long".to_string())?
    }

    /// Walks the pages until they cover `total_items`. A page cut short, a full page without a
    /// count, or a count that changes between pages is a failed read rather than a shorter list.
    async fn fetch_account_pages(&self) -> Result<HashSet<Address>, String> {
        let mut accounts = HashSet::new();
        let mut listed: u64 = 0;
        let mut first_total = None;
        for page in 1..=ACCOUNTS_MAX_PAGES {
            let answer: OzAccounts = self
                .get_json(format!(
                    "{}/api/v1/relayers/?page={page}&per_page={ACCOUNTS_PAGE_SIZE}",
                    self.base_url
                ))
                .await?;
            let entries = answer.data.ok_or("no relayer list in the answer")?;
            let received = entries.len();
            listed += received as u64;
            accounts.extend(entries.into_iter().filter_map(OzAccount::evm_address));
            let total = match answer.pagination {
                Some(p) => p.total_items,
                None if page == 1 && received < ACCOUNTS_PAGE_SIZE => return Ok(accounts),
                None => return Err("a page of relayers without a count".into()),
            };
            if *first_total.get_or_insert(total) != total {
                return Err("the relayer list changed while it was read".into());
            }
            if listed >= total {
                return Ok(accounts);
            }
            if received == 0 {
                return Err(format!("{listed} of {total} relayers listed"));
            }
        }
        Err(format!("more than {ACCOUNTS_MAX_PAGES} pages of relayers"))
    }

    /// The configured relayer's broadcaster, rather than an arbitrary account
    /// in the API key's list. A read is reused for [`BROADCASTER_REFRESH`] and
    /// concurrent callers share one read. A failed read answers the last
    /// address and is not repeated for [`BROADCASTER_RETRY`]; with no address
    /// ever read the request is refused, since it cannot safely be simulated.
    pub(crate) async fn broadcast_address(&self) -> Result<Address, ApiError> {
        if let Some(answer) = self.stored_broadcaster() {
            return answer;
        }
        let _reading = self.broadcaster_read.lock().await;
        if let Some(answer) = self.stored_broadcaster() {
            return answer;
        }
        let result = self.fetch_own_account().await;
        super::metrics::refresh("broadcast_address", matches!(result, Ok(Some(_))));
        let mut stored = self.broadcaster.lock();
        let last = stored.and_then(|stored| stored.address);
        let (address, until) = match result {
            Ok(Some(address)) => (Some(address), BROADCASTER_REFRESH),
            Ok(None) => {
                tracing::warn!("economy: the configured OZ relayer reports no EVM address");
                (last, BROADCASTER_RETRY)
            }
            Err(error) => {
                tracing::warn!(%error, "economy: could not read the configured OZ relayer's address");
                (last, BROADCASTER_RETRY)
            }
        };
        *stored = Some(StoredBroadcaster {
            address,
            until: Instant::now() + until,
        });
        address.ok_or_else(broadcaster_unknown)
    }

    /// The stored broadcaster while it is current; `None` when it must be read.
    fn stored_broadcaster(&self) -> Option<Result<Address, ApiError>> {
        let stored = (*self.broadcaster.lock())?;
        (Instant::now() < stored.until).then(|| stored.address.ok_or_else(broadcaster_unknown))
    }

    async fn fetch_own_account(&self) -> Result<Option<Address>, String> {
        let answer: OzOneAccount = self
            .get_json(format!(
                "{}/api/v1/relayers/{}",
                self.base_url, self.relayer_id
            ))
            .await?;
        Ok(answer.data.and_then(OzAccount::evm_address))
    }

    async fn get_json<T: DeserializeOwned>(&self, url: String) -> Result<T, String> {
        let resp = self
            .http
            .get(url)
            .timeout(ACCOUNTS_REQUEST_TIMEOUT)
            .header(reqwest::header::AUTHORIZATION, self.bearer())
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("status {}", status.as_u16()));
        }
        let body = read_body_capped(resp, OZ_BODY_CAP)
            .await
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&body).map_err(|e| e.to_string())
    }

    fn transactions_url(&self) -> String {
        format!(
            "{}/api/v1/relayers/{}/transactions",
            self.base_url, self.relayer_id
        )
    }

    fn transaction_url(&self, tx_id: &str) -> String {
        format!("{}/{}", self.transactions_url(), tx_id)
    }

    fn bearer(&self) -> String {
        format!("Bearer {}", self.api_key)
    }

    /// Submits the call and waits for its hash. Only an answer that proves the relayer created no
    /// transaction is a refusal: a 400 or 422 to the submission (`RelayerRefused`), another 4xx
    /// (`RelayerFailed`), or a connection that never opened (`RelayerUnavailable`). Once the
    /// relayer may hold the transaction (a submission cut after it was sent, a 5xx, a hop's 408 or
    /// 499, a 2xx that cannot be read), the outcome is unknown: `RelayerTimeout`. Each of those
    /// keeps the buyer's quota slot, which also counts against the shared daily relay budget until
    /// it ages out, so a long relayer outage can use that budget up: watch the rate of 504s.
    pub async fn send_meta_transaction(&self, tx: &TransactionData) -> Result<String, ApiError> {
        let resp = self
            .http
            .post(self.transactions_url())
            .header(reqwest::header::AUTHORIZATION, self.bearer())
            .json(&serde_json::json!({ "to": tx.params[0], "data": tx.params[1], "speed": self.speed, "value": "0x0" }))
            .send()
            .await
            .map_err(|e| match e {
                SendError::Refused(m) => {
                    ApiError::RelayerUnavailable(format!("relayer request refused: {m}"))
                }
                SendError::Http(ref h) if h.is_connect() => {
                    ApiError::RelayerUnavailable(format!("relayer could not be reached: {e}"))
                }
                SendError::Http(_) => ApiError::RelayerTimeout(format!(
                    "the relayer did not answer after the request was sent: {e}"
                )),
            })?;

        let status = resp.status();
        let body = read_body_capped(resp, OZ_BODY_CAP)
            .await
            .unwrap_or_default();
        if !status.is_success() {
            let text = String::from_utf8_lossy(&body).into_owned();
            if status.as_u16() == 422 || status.as_u16() == 400 {
                return Err(ApiError::RelayerRefused(text));
            }
            let message = format!(
                "The relayer responded with a {} status code: {text}",
                status.as_u16()
            );
            return Err(
                if status.is_server_error() || a_hop_gave_up(status.as_u16()) {
                    ApiError::RelayerTimeout(message)
                } else {
                    ApiError::RelayerFailed(message)
                },
            );
        }
        let parsed: OzResponse = serde_json::from_slice(&body).map_err(|e| {
            ApiError::RelayerTimeout(format!("relayer accepted the request, decode failed: {e}"))
        })?;
        let tx_data = match (parsed.success, parsed.data) {
            (true, Some(d)) => d,
            _ => {
                return Err(ApiError::RelayerTimeout(format!(
                    "relayer accepted the request without a transaction: {}",
                    parsed.error.unwrap_or_else(|| "unexpected response".into())
                )));
            }
        };
        super::metrics::provider_event("oz", &tx_data.status);
        if FAILED_STATUSES.contains(&tx_data.status.as_str())
            && let Some(err) = tx_data.broadcast_failure()
        {
            return Err(err);
        }
        let signed = tx_data.hash.flatten();
        if BROADCAST_STATUSES.contains(&tx_data.status.as_str())
            && let Some(hash) = signed
        {
            return Ok(hash);
        }
        self.wait_for_broadcast(&tx_data.id, signed).await
    }

    /// Polls `tx_id` until it has a hash in a broadcast status, a terminal status, or the budget
    /// runs out. A status answer is evidence only when it is a success about this transaction;
    /// any other answer is read as no answer. A terminal status carrying a valid hash reports
    /// `BroadcastFailed` so the relay can record the hash. An explicit `"hash": null` with no hash
    /// seen before is a refusal (`RelayerRefused`). The remaining terminal cases are indeterminate.
    async fn wait_for_broadcast(
        &self,
        tx_id: &str,
        mut signed: Option<String>,
    ) -> Result<String, ApiError> {
        let url = self.transaction_url(tx_id);
        // The checks run until the configured budget, `sleep × checks`: the
        // backoff starts under one interval, so a count of attempts would
        // give up early.
        let deadline =
            tokio::time::Instant::now() + self.sleep.saturating_mul(self.max_status_checks);
        let mut delays = Self::backoff(self.sleep);
        let mut first = true;
        loop {
            if !std::mem::take(&mut first) {
                let delay = delays.next().unwrap_or(self.sleep);
                tokio::time::sleep(
                    delay.min(deadline.saturating_duration_since(tokio::time::Instant::now())),
                )
                .await;
                if tokio::time::Instant::now() >= deadline {
                    break;
                }
            }
            let Ok(resp) = self
                .http
                .get(&url)
                .timeout(
                    deadline
                        .saturating_duration_since(tokio::time::Instant::now())
                        .max(Duration::from_millis(1)),
                )
                .header(reqwest::header::AUTHORIZATION, self.bearer())
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            let Ok(body) = read_body_capped(resp, OZ_BODY_CAP).await else {
                continue;
            };
            let Ok(OzResponse { success, data, .. }) = serde_json::from_slice::<OzResponse>(&body)
            else {
                continue;
            };
            let Some(data) = data.filter(|d| success && d.id == tx_id) else {
                continue;
            };
            if FAILED_STATUSES.contains(&data.status.as_str()) {
                super::metrics::provider_event("oz", &data.status);
                if let Some(err) = data.broadcast_failure() {
                    return Err(err);
                }
                let reason = data
                    .status_reason
                    .clone()
                    .unwrap_or_else(|| data.status.clone());
                // A terminal status is the relayer's view, not proof that a transaction it signed
                // can no longer land. Only an explicit null hash, with none seen before, says it
                // never signed one.
                return Err(match (&data.hash, &signed) {
                    (Some(None), None) => {
                        ApiError::RelayerRefused(format!("Transaction {}: {}", data.status, reason))
                    }
                    _ => ApiError::RelayerTimeout(format!(
                        "Transaction {} after the relayer may have signed it ({}): {reason}",
                        data.status,
                        data.hash
                            .clone()
                            .flatten()
                            .or(signed)
                            .unwrap_or_else(|| "no hash reported".into())
                    )),
                });
            }
            if let Some(Some(hash)) = data.hash {
                if BROADCAST_STATUSES.contains(&data.status.as_str()) {
                    return Ok(hash);
                }
                signed = Some(hash);
            }
        }
        self.cancel_transaction(tx_id).await;
        Err(ApiError::RelayerTimeout(
            "The relayer took too long to respond: The limit of status checks was reached".into(),
        ))
    }

    /// The waits between status checks: from a quarter second, doubling up
    /// to the configured interval (`OZ_SLEEP_TIME_BETWEEN_CHECKS_MS`), so a
    /// transaction broadcast after the first checks is seen within one
    /// interval.
    fn backoff(sleep: Duration) -> impl Iterator<Item = Duration> {
        std::iter::successors(Some(sleep.min(Duration::from_millis(250))), move |d| {
            Some(d.saturating_mul(2).min(sleep))
        })
    }

    async fn cancel_transaction(&self, tx_id: &str) {
        let url = self.transaction_url(tx_id);
        let result = self
            .http
            .request(reqwest::Method::DELETE, &url)
            .header(reqwest::header::AUTHORIZATION, self.bearer())
            .timeout(CANCEL_REQUEST_TIMEOUT)
            .send()
            .await;
        if let Err(e) = result {
            tracing::warn!(tx_id, error = %e, "relayer cancel request failed");
        }
    }
}

fn broadcaster_unknown() -> ApiError {
    ApiError::RelayerUnavailable("Could not read the configured relayer's address.".into())
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "test support"
)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn broadcast_is_checked_immediately_and_pending_statuses_retry() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        for pending in [0, 1] {
            let calls = Arc::new(AtomicUsize::new(0));
            let observed = calls.clone();
            let app = axum::Router::new().route("/api/v1/relayers/rid/transactions/tx", axum::routing::get(move || {
                let check = observed.fetch_add(1, Ordering::SeqCst);
                async move {
                    axum::Json(serde_json::json!({"success": true, "data": {
                        "id": "tx", "status": if check < pending { "pending" } else { "submitted" },
                        "hash": if check < pending { None } else { Some("0xhash") }
                    }}))
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let relayer = Relayer::new(
                Outbound::for_tests(),
                &url,
                "rid",
                "key",
                "fast",
                3,
                if pending == 0 {
                    Duration::from_secs(60)
                } else {
                    Duration::from_millis(10)
                },
            );
            let result = tokio::time::timeout(
                Duration::from_secs(2),
                relayer.wait_for_broadcast("tx", None),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(result, "0xhash");
            assert_eq!(calls.load(Ordering::SeqCst), pending + 1);
            server.abort();
        }
    }

    #[tokio::test]
    async fn exhausted_status_checks_cancel_the_transaction() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let checks = Arc::new(AtomicUsize::new(0));
        let cancellations = Arc::new(AtomicUsize::new(0));
        let observed = checks.clone();
        let cancelled = cancellations.clone();
        let app = axum::Router::new().route(
            "/api/v1/relayers/rid/transactions/tx",
            axum::routing::get(move || {
                observed.fetch_add(1, Ordering::SeqCst);
                async { axum::http::StatusCode::SERVICE_UNAVAILABLE }
            })
            .delete(move || {
                cancelled.fetch_add(1, Ordering::SeqCst);
                async { axum::http::StatusCode::NO_CONTENT }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let relayer = Relayer::new(
            Outbound::for_tests(),
            &url,
            "rid",
            "key",
            "fast",
            3,
            Duration::from_millis(10),
        );
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            relayer.wait_for_broadcast("tx", None),
        )
        .await
        .unwrap();
        assert!(matches!(result, Err(ApiError::RelayerTimeout(_))));
        let checks = checks.load(Ordering::SeqCst);
        assert!(
            (1..=3).contains(&checks),
            "{checks} checks in a 30 ms budget"
        );
        assert_eq!(cancellations.load(Ordering::SeqCst), 1);
        server.abort();
    }

    async fn serve(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (
            url,
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
        )
    }

    fn relayer(url: &str) -> Relayer {
        Relayer::new(
            Outbound::for_tests(),
            url,
            "rid",
            "key",
            "fast",
            3,
            Duration::from_millis(10),
        )
    }

    fn expire_broadcaster(relayer: &Relayer) {
        if let Some(stored) = relayer.broadcaster.lock().as_mut() {
            stored.until = Instant::now();
        }
    }

    /// The configured broadcaster: one shared read, reused until it expires; a
    /// failed read later answers the last address, and with none ever read it
    /// refuses without reading again inside the retry delay.
    #[tokio::test]
    async fn the_broadcaster_address_is_cached_shared_and_falls_back_to_the_last_read() {
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        const BROADCASTER: &str = "0x00000000000000000000000000000000000a11ce";
        let reads = Arc::new(AtomicUsize::new(0));
        let failing = Arc::new(AtomicBool::new(true));
        let (counted, fails) = (reads.clone(), failing.clone());
        let app = axum::Router::new().route(
            "/api/v1/relayers/rid",
            axum::routing::get(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                let fail = fails.load(Ordering::SeqCst);
                async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    if fail {
                        return axum::http::StatusCode::BAD_GATEWAY.into_response();
                    }
                    axum::Json(serde_json::json!({
                        "data": { "address": BROADCASTER, "network_type": "evm" }
                    }))
                    .into_response()
                }
            }),
        );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url);

        let cold = relayer.broadcast_address().await;
        assert!(matches!(cold, Err(ApiError::RelayerUnavailable(_))));
        assert!(matches!(
            relayer.broadcast_address().await,
            Err(ApiError::RelayerUnavailable(_))
        ));
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "a cold failure is not retried at once"
        );

        failing.store(false, Ordering::SeqCst);
        expire_broadcaster(&relayer);
        let expected: Address = BROADCASTER.parse().unwrap();
        let concurrent =
            futures::future::join_all((0..8).map(|_| relayer.broadcast_address())).await;
        assert!(
            concurrent
                .iter()
                .all(|a| matches!(a, Ok(a) if *a == expected))
        );
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "concurrent callers share one read"
        );
        assert_eq!(relayer.broadcast_address().await.unwrap(), expected);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "a current address is reused"
        );

        failing.store(true, Ordering::SeqCst);
        expire_broadcaster(&relayer);
        assert_eq!(relayer.broadcast_address().await.unwrap(), expected);
        assert_eq!(relayer.broadcast_address().await.unwrap(), expected);
        assert_eq!(
            reads.load(Ordering::SeqCst),
            3,
            "the last address covers the retry delay"
        );
        server.abort();
    }

    /// While the accounts list cannot be read, concurrent and following callers share one read
    /// instead of each reading it again, and get nothing rather than an empty list while the
    /// configured relayer's own account cannot be read either; the background pass retries it.
    #[tokio::test]
    async fn a_failed_accounts_read_is_shared_and_not_repeated_per_call() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let app = axum::Router::new().route(
            "/api/v1/relayers/",
            axum::routing::get(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }
            }),
        );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url);
        let (a, b) = tokio::join!(relayer.accounts(), relayer.accounts());
        assert!(a.is_none() && b.is_none());
        assert!(relayer.accounts().await.is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        server.abort();
    }

    fn account(n: u8) -> Address {
        Address::repeat_byte(n)
    }

    /// A relayer list that answers `pages[page - 1]` as `data` with `total` as its count (none
    /// when `total` is `None`), records each `per_page` asked for and counts the reads of page 1.
    async fn listing(
        pages: Vec<serde_json::Value>,
        total: Option<u64>,
    ) -> (
        String,
        tokio::task::JoinHandle<()>,
        Arc<std::sync::atomic::AtomicUsize>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let reads = Arc::new(AtomicUsize::new(0));
        let counted = reads.clone();
        let app = axum::Router::new().route(
            "/api/v1/relayers/",
            axum::routing::get(
                move |axum::extract::Query(q): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| {
                    let page: usize = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1);
                    assert_eq!(q.get("per_page"), Some(&ACCOUNTS_PAGE_SIZE.to_string()));
                    if page == 1 {
                        counted.fetch_add(1, Ordering::SeqCst);
                    }
                    let data = pages
                        .get(page - 1)
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!([]));
                    let mut body = serde_json::json!({ "success": true, "data": data });
                    if let Some(total) = total {
                        body["pagination"] = serde_json::json!({
                            "current_page": page, "per_page": 2, "total_items": total
                        });
                    }
                    async move { axum::Json(body) }
                },
            ),
        );
        let (url, server) = serve(app).await;
        (url, server, reads)
    }

    fn evm(address: Address) -> serde_json::Value {
        serde_json::json!({ "id": format!("{address:#x}"), "network_type": "evm", "address": format!("{address:#x}") })
    }

    /// The list is read page by page until the pages cover `total_items`, even when the relayer
    /// answers fewer entries per page than asked.
    #[tokio::test]
    async fn every_page_of_relayer_accounts_is_read() {
        let (url, server, _) = listing(
            vec![
                serde_json::json!([evm(account(1)), evm(account(2))]),
                serde_json::json!([evm(account(3)), evm(account(4))]),
                serde_json::json!([evm(account(5))]),
            ],
            Some(5),
        )
        .await;
        let accounts = relayer(&url).accounts().await.unwrap();
        assert_eq!(
            *accounts,
            (1..=5).map(account).collect::<HashSet<_>>(),
            "{accounts:?}"
        );
        server.abort();
    }

    /// Pages that end before `total_items` is covered, or a full page without a count, are a
    /// failed read, not a shorter list.
    #[tokio::test]
    async fn an_incomplete_relayer_list_is_a_failed_read() {
        let full: Vec<_> = (1..=ACCOUNTS_PAGE_SIZE)
            .map(|n| evm(account(u8::try_from(n).unwrap_or(u8::MAX))))
            .collect();
        for (pages, total) in [
            (vec![serde_json::json!([evm(account(1))])], Some(3)),
            (vec![serde_json::Value::Array(full)], None),
        ] {
            let (url, server, _) = listing(pages, total).await;
            let relayer = relayer(&url);
            assert!(relayer.refresh_accounts().await.is_err());
            assert!(relayer.accounts().await.is_none());
            server.abort();
        }
    }

    /// Addresses are compared as addresses: any letter case, with or without `0x`, while
    /// non-EVM relayers and unparseable entries are left out.
    #[tokio::test]
    async fn relayer_accounts_are_parsed_as_evm_addresses() {
        let checksummed = account(0xab).to_checksum(None);
        let bare = format!("{:x}", account(0xcd));
        let (url, server, _) = listing(
            vec![serde_json::json!([
                { "network_type": "evm", "address": checksummed },
                { "address": format!(" {bare} ") },
                { "network_type": "solana", "address": "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU" },
                { "network_type": "evm", "address": "not-an-address" },
                { "network_type": "evm" },
            ])],
            Some(5),
        )
        .await;
        let accounts = relayer(&url).accounts().await.unwrap();
        assert_eq!(
            *accounts,
            HashSet::from([account(0xab), account(0xcd)]),
            "{accounts:?}"
        );
        server.abort();
    }

    /// A list read once answers later callers without another read until the background pass
    /// finds it due.
    #[tokio::test]
    async fn a_read_relayer_list_is_reused() {
        use std::sync::atomic::Ordering;
        let (url, server, reads) =
            listing(vec![serde_json::json!([evm(account(1))])], Some(1)).await;
        let relayer = relayer(&url);
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        relayer.refresh_accounts().await.unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        server.abort();
    }

    /// Once a list is stored, a caller gets it even after it expired, without waiting for a
    /// read; the background pass reads again, and a failed read keeps the last list.
    #[tokio::test]
    async fn a_failed_read_after_a_good_one_keeps_the_last_list() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let down = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let (failing, counted) = (down.clone(), reads.clone());
        let app = axum::Router::new().route(
            "/api/v1/relayers/",
            axum::routing::get(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                let down = failing.load(Ordering::SeqCst);
                async move {
                    if down {
                        Err(axum::http::StatusCode::SERVICE_UNAVAILABLE)
                    } else {
                        Ok(axum::Json(serde_json::json!({
                            "success": true, "data": [evm(account(1))],
                            "pagination": { "current_page": 1, "per_page": 50, "total_items": 1 }
                        })))
                    }
                }
            }),
        );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url);
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        down.store(true, Ordering::SeqCst);
        if let Some(stored) = relayer.accounts.lock().as_mut() {
            stored.until = Instant::now();
        }
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        assert_eq!(
            reads.load(Ordering::SeqCst),
            1,
            "a caller never waits for a read"
        );
        assert!(relayer.refresh_accounts().await.is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        server.abort();
    }

    /// When the list was never read, the configured relayer's own account is still refused.
    #[tokio::test]
    async fn an_unreadable_list_still_refuses_the_configured_relayer() {
        let app = axum::Router::new()
            .route(
                "/api/v1/relayers/",
                axum::routing::get(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/api/v1/relayers/rid",
                axum::routing::get(|| async {
                    axum::Json(serde_json::json!({ "success": true, "data": evm(account(7)) }))
                }),
            );
        let (url, server) = serve(app).await;
        let accounts = relayer(&url).accounts().await.unwrap();
        assert_eq!(*accounts, HashSet::from([account(7)]), "{accounts:?}");
        server.abort();
    }

    /// Until a list is read, each pass reads the configured relayer's own account again, so a
    /// first failure of that read does not leave it unrefused.
    #[tokio::test]
    async fn the_configured_relayer_is_read_again_until_a_list_is_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let own_reads = Arc::new(AtomicUsize::new(0));
        let counted = own_reads.clone();
        let app = axum::Router::new()
            .route(
                "/api/v1/relayers/",
                axum::routing::get(|| async { axum::http::StatusCode::FORBIDDEN }),
            )
            .route(
                "/api/v1/relayers/rid",
                axum::routing::get(move || {
                    let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
                    async move {
                        if first {
                            Err(axum::http::StatusCode::SERVICE_UNAVAILABLE)
                        } else {
                            Ok(axum::Json(
                                serde_json::json!({ "success": true, "data": evm(account(7)) }),
                            ))
                        }
                    }
                }),
            );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url);
        assert!(relayer.accounts().await.is_none());
        assert!(relayer.refresh_accounts().await.is_err());
        assert_eq!(
            *relayer.accounts().await.unwrap(),
            HashSet::from([account(7)])
        );
        assert_eq!(own_reads.load(Ordering::SeqCst), 2);
        server.abort();
    }

    /// A count that changes between pages is a failed read: a relayer removed mid-read moves
    /// later entries up a page, which a shrinking count alone would not show. The last list stays.
    #[tokio::test]
    async fn a_relayer_list_that_changes_while_read_is_a_failed_read() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let changing = Arc::new(AtomicBool::new(false));
        let flag = changing.clone();
        let app = axum::Router::new().route(
            "/api/v1/relayers/",
            axum::routing::get(
                move |axum::extract::Query(q): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| {
                    let page = q.get("page").cloned().unwrap_or_default();
                    let body = match (flag.load(Ordering::SeqCst), page.as_str()) {
                        (false, _) => serde_json::json!({
                            "success": true, "data": [evm(account(1))],
                            "pagination": { "total_items": 1 }
                        }),
                        (true, "1") => serde_json::json!({
                            "success": true, "data": [evm(account(2)), evm(account(3))],
                            "pagination": { "total_items": 4 }
                        }),
                        (true, _) => serde_json::json!({
                            "success": true, "data": [evm(account(5))],
                            "pagination": { "total_items": 3 }
                        }),
                    };
                    async move { axum::Json(body) }
                },
            ),
        );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url);
        relayer.refresh_accounts().await.unwrap();
        changing.store(true, Ordering::SeqCst);
        if let Some(stored) = relayer.accounts.lock().as_mut() {
            stored.until = Instant::now();
        }
        assert!(relayer.refresh_accounts().await.is_err());
        assert_eq!(
            *relayer.accounts().await.unwrap(),
            HashSet::from([account(1)])
        );
        server.abort();
    }

    /// A caller waits for the first read only up to `first_wait`, and gets nothing rather than an
    /// empty list; the background pass still reads and stores the list.
    #[tokio::test]
    async fn a_caller_stops_waiting_for_a_slow_first_read() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let slow = Arc::new(AtomicBool::new(true));
        let flag = slow.clone();
        let app = axum::Router::new().route(
            "/api/v1/relayers/",
            axum::routing::get(move || {
                let slow = flag.load(Ordering::SeqCst);
                async move {
                    if slow {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                    }
                    axum::Json(serde_json::json!({
                        "success": true, "data": [evm(account(1))],
                        "pagination": { "total_items": 1 }
                    }))
                }
            }),
        );
        let (url, server) = serve(app).await;
        let relayer = relayer(&url).with_first_wait(Duration::from_millis(50));
        let started = Instant::now();
        assert!(relayer.accounts().await.is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
        slow.store(false, Ordering::SeqCst);
        relayer.refresh_accounts().await.unwrap();
        assert!(relayer.accounts().await.unwrap().contains(&account(1)));
        server.abort();
    }

    const HASH: &str = "0x00000000000000000000000000000000000000000000000000000000000000ab";

    /// A relayer whose submission answers `post` and whose status checks answer `polls` in order,
    /// the last one repeated.
    async fn oz(
        post: serde_json::Value,
        polls: Vec<serde_json::Value>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let polls = Arc::new(polls);
        let at = Arc::new(AtomicUsize::new(0));
        let app = axum::Router::new()
            .route(
                "/api/v1/relayers/rid/transactions",
                axum::routing::post(move || {
                    let post = post.clone();
                    async move { axum::Json(post) }
                }),
            )
            .route(
                "/api/v1/relayers/rid/transactions/tx",
                axum::routing::get(move || {
                    let i = at.fetch_add(1, Ordering::SeqCst).min(polls.len() - 1);
                    let answer = polls[i].clone();
                    async move { axum::Json(answer) }
                })
                .delete(|| async { axum::http::StatusCode::NO_CONTENT }),
            );
        serve(app).await
    }

    fn status(status: &str, hash: Option<Option<&str>>) -> serde_json::Value {
        let mut data = serde_json::json!({"id": "tx", "status": status, "status_reason": "failed"});
        if let Some(hash) = hash {
            data["hash"] = serde_json::json!(hash);
        }
        serde_json::json!({"success": true, "data": data})
    }

    async fn relay(
        post: serde_json::Value,
        polls: Vec<serde_json::Value>,
    ) -> Result<String, ApiError> {
        let (url, server) = oz(post, polls).await;
        let tx = TransactionData {
            from: "0x0000000000000000000000000000000000000001".into(),
            params: vec![
                "0x0000000000000000000000000000000000000002".into(),
                "0x12".into(),
            ],
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            relayer(&url).send_meta_transaction(&tx),
        )
        .await
        .unwrap();
        server.abort();
        result
    }

    /// The control: a terminal status that says, with an explicit null, that the relayer holds
    /// no hash, after a submission with none either, is a refusal: nothing was signed.
    #[tokio::test]
    async fn a_terminal_status_with_an_explicit_null_hash_is_a_refusal() {
        for terminal in ["failed", "canceled", "expired"] {
            let result = relay(
                status("pending", Some(None)),
                vec![status(terminal, Some(None))],
            )
            .await;
            assert!(
                matches!(result, Err(ApiError::RelayerRefused(_))),
                "{terminal}: {result:?}"
            );
        }
    }

    #[tokio::test]
    async fn terminal_status_with_a_valid_hash_reports_the_broadcast_failure() {
        for terminal in ["failed", "canceled", "expired"] {
            let mut answer = status(terminal, Some(Some(HASH)));
            answer["data"]
                .as_object_mut()
                .unwrap()
                .remove("status_reason");
            let result = relay(status("pending", Some(None)), vec![answer.clone()]).await;
            let immediate = relay(answer, vec![status("failed", Some(None))]).await;
            for result in [result, immediate] {
                assert!(
                    matches!(
                        result,
                        Err(ApiError::BroadcastFailed { ref message, ref tx_hash })
                            if tx_hash == HASH && message == &format!("Transaction {terminal}: {terminal}")
                    ),
                    "{result:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_terminal_status_with_a_missing_or_invalid_hash_is_in_flight() {
        for terminal in [
            status("failed", Some(Some(""))),
            status("expired", Some(Some("0xfeed"))),
            status("failed", None),
        ] {
            let result = relay(status("pending", Some(None)), vec![terminal.clone()]).await;
            assert!(
                matches!(result, Err(ApiError::RelayerTimeout(_))),
                "{terminal}: {result:?}"
            );
        }
    }

    /// A status answer that is not a success about this transaction is no answer: an explicit null
    /// hash in it proves nothing, and the checks run out in flight.
    #[tokio::test]
    async fn a_status_answer_about_something_else_is_no_evidence() {
        let mut refused = status("failed", Some(None));
        refused["success"] = serde_json::json!(false);
        let mut other = status("failed", Some(Some(HASH)));
        other["data"]["id"] = serde_json::json!("another");
        for answer in [refused, other] {
            let result = relay(status("pending", Some(None)), vec![answer.clone()]).await;
            assert!(
                matches!(result, Err(ApiError::RelayerTimeout(_))),
                "{answer}: {result:?}"
            );
        }
    }

    /// A hash seen in the submission or an earlier status is evidence the relayer signed it: a
    /// later terminal status with a null hash does not make it "never sent".
    #[tokio::test]
    async fn a_hash_seen_before_keeps_a_later_terminal_status_in_flight() {
        let in_submission = relay(
            status("sent", Some(Some(HASH))),
            vec![status("failed", Some(None))],
        )
        .await;
        assert!(
            matches!(in_submission, Err(ApiError::RelayerTimeout(_))),
            "{in_submission:?}"
        );
        let in_a_poll = relay(
            status("pending", Some(None)),
            vec![
                status("sent", Some(Some(HASH))),
                status("failed", Some(None)),
            ],
        )
        .await;
        assert!(
            matches!(in_a_poll, Err(ApiError::RelayerTimeout(_))),
            "{in_a_poll:?}"
        );
    }

    /// A 400 or 422 to the submission created no transaction. A 5xx, or a 2xx that cannot be read,
    /// may follow the relayer creating one.
    #[tokio::test]
    async fn the_submission_is_refused_only_when_no_transaction_was_created() {
        let tx = TransactionData {
            from: "0x0000000000000000000000000000000000000001".into(),
            params: vec![
                "0x0000000000000000000000000000000000000002".into(),
                "0x12".into(),
            ],
        };
        // 'r' RelayerRefused, 'f' RelayerFailed: no transaction created. 't' RelayerTimeout.
        for (code, body, expected) in [
            (422u16, "simulation reverted", 'r'),
            (400, "bad request", 'r'),
            (401, "unauthorized", 'f'),
            (404, "not found", 'f'),
            (429, "too many requests", 'f'),
            (408, "request timeout", 't'),
            (499, "client closed request", 't'),
            (500, "internal", 't'),
            (200, "not json", 't'),
        ] {
            let app = axum::Router::new().route(
                "/api/v1/relayers/rid/transactions",
                axum::routing::post(move || async move {
                    (axum::http::StatusCode::from_u16(code).unwrap(), body)
                }),
            );
            let (url, server) = serve(app).await;
            let result = relayer(&url).send_meta_transaction(&tx).await;
            let matched = match expected {
                'r' => matches!(result, Err(ApiError::RelayerRefused(_))),
                'f' => matches!(result, Err(ApiError::RelayerFailed(_))),
                _ => matches!(result, Err(ApiError::RelayerTimeout(_))),
            };
            assert!(matched, "{code}: {result:?}");
            server.abort();
        }
    }

    /// A submission whose connection never opened sent nothing (`RelayerUnavailable`, 503, the
    /// slot released). One cut after the request went out may have reached the relayer
    /// (`RelayerTimeout`, 504, the slot kept).
    #[tokio::test]
    async fn a_submission_cut_after_it_was_sent_is_in_flight() {
        use crate::evm::transaction::{ReservationDisposition, reservation_disposition};
        let tx = TransactionData {
            from: "0x0000000000000000000000000000000000000001".into(),
            params: vec![
                "0x0000000000000000000000000000000000000002".into(),
                "0x12".into(),
            ],
        };
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let never_opened = relayer(&url).send_meta_transaction(&tx).await.unwrap_err();
        assert!(
            matches!(never_opened, ApiError::RelayerUnavailable(_)),
            "{never_opened:?}"
        );
        assert_eq!(
            reservation_disposition(&never_opened),
            ReservationDisposition::Release
        );

        let cutting = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", cutting.local_addr().unwrap());
        let server = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut socket, _) = cutting.accept().await.unwrap();
            let mut request = [0u8; 4096];
            let _ = socket.read(&mut request).await;
            drop(socket);
        });
        let cut = relayer(&url).send_meta_transaction(&tx).await.unwrap_err();
        assert!(matches!(cut, ApiError::RelayerTimeout(_)), "{cut:?}");
        assert_eq!(reservation_disposition(&cut), ReservationDisposition::Keep);
        server.abort();
    }

    #[test]
    fn the_status_checks_back_off_up_to_the_configured_interval() {
        let ms = |v: u64| Duration::from_millis(v);
        assert_eq!(
            Relayer::backoff(ms(800)).take(5).collect::<Vec<_>>(),
            [ms(250), ms(500), ms(800), ms(800), ms(800)]
        );
        assert_eq!(
            Relayer::backoff(ms(100)).take(3).collect::<Vec<_>>(),
            [ms(100), ms(100), ms(100)]
        );
    }

    #[test]
    fn urls_are_the_defender_relayer_api() {
        let r = Relayer::new(
            Outbound::for_tests(),
            "https://api.defender.example/",
            "rid",
            "key",
            "fast",
            1,
            Duration::ZERO,
        );
        assert_eq!(
            r.transactions_url(),
            "https://api.defender.example/api/v1/relayers/rid/transactions"
        );
        assert_eq!(
            r.transaction_url("tx-1"),
            "https://api.defender.example/api/v1/relayers/rid/transactions/tx-1"
        );
    }
}
