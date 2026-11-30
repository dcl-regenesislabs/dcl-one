//! The telemetry store over the ClickHouse HTTP interface, as the reader user. A query is the
//! SQL in the body and its parameters as `param_<name>`; the password travels in a header, never
//! in the URL. `wait_end_of_query` makes a failure arrive as an error status instead of a cut
//! `200`, so each result is buffered whole on both sides: it is capped at
//! [`MAX_RESULT_BYTES`] by the store (`max_result_bytes`) and by this reader. At most
//! `max_concurrent` queries run from this process at once (the reader's concurrency is shared by
//! every replica), `tail_queries` of them reserved for tail polls so open tails never starve
//! pages, and the rest for requests; a query that cannot start within a second is answered as
//! busy. Parameter
//! values are sent in the store's escaped text form, so a tab, newline or backslash a caller
//! typed arrives as written.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::error::ApiError;
use crate::queries::Query;

/// The largest result the store builds for one query (`max_result_bytes`, its in-memory size):
/// a page of 1001 entries of 8192 ASCII characters is about 8 MiB. A larger one fails as
/// [`StoreError::TooLarge`], and a log page is then read again with fewer rows.
pub const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
/// The largest response read: the result above as JSON, with room for its escaping.
pub const MAX_RESPONSE_BYTES: usize = 2 * MAX_RESULT_BYTES;
/// The readiness probe's own deadline; it never waits for a query slot.
pub const PING_TIMEOUT: Duration = Duration::from_secs(2);
/// How long a query waits for a free slot before it is refused as busy.
const SLOT_WAIT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// The store or this process is at its concurrency limit.
    #[error("the store is busy")]
    Busy,
    /// The query ran past its time or memory limit.
    #[error("the query took too long")]
    Timeout,
    /// The result is larger than [`MAX_RESULT_BYTES`].
    #[error("the result is too large")]
    TooLarge,
    #[error("the store is unavailable: {0}")]
    Unavailable(String),
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::Busy => ApiError::unavailable("The store is busy; try again shortly", 1),
            StoreError::Timeout => {
                ApiError::timeout("The query took too long; narrow the time range or the filters")
            }
            StoreError::TooLarge => ApiError::unprocessable(
                "The result is too large; narrow the time range or the filters, or ask for fewer rows",
            ),
            StoreError::Unavailable(reason) => {
                tracing::warn!(%reason, "store query failed");
                ApiError::unavailable("The telemetry store is unavailable", 5)
            }
        }
    }
}

/// What the store's exception code means for the caller.
pub fn classify(code: Option<u32>) -> StoreError {
    match code {
        // TOO_MANY_ROWS_OR_BYTES: the result is over `max_result_bytes`.
        Some(396) => StoreError::TooLarge,
        // TIMEOUT_EXCEEDED, TOO_SLOW, TOO_MANY_ROWS, TOO_MANY_BYTES, MEMORY_LIMIT_EXCEEDED: the
        // query asked too much.
        Some(159 | 160 | 158 | 307 | 241) => StoreError::Timeout,
        // TOO_MANY_SIMULTANEOUS_QUERIES
        Some(202) => StoreError::Busy,
        Some(code) => StoreError::Unavailable(format!("exception {code}")),
        None => StoreError::Unavailable("no exception code".into()),
    }
}

/// The code of a ClickHouse error: the `X-ClickHouse-Exception-Code` header, else the
/// `Code: N.` prefix of the body.
pub fn exception_code(header: Option<&str>, body: &str) -> Option<u32> {
    header.and_then(|h| h.trim().parse().ok()).or_else(|| {
        let rest = body.trim_start().strip_prefix("Code: ")?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

pub struct StoreConfig {
    pub url: String,
    pub user: String,
    pub password: String,
    pub database: String,
    pub max_concurrent: usize,
    /// Of `max_concurrent`, the queries kept for tail polls (at least 1, fewer than the total).
    pub tail_queries: usize,
    /// The server-side limit of one query, also this client's deadline (plus a margin).
    pub query_timeout: Duration,
}

#[derive(Clone)]
pub struct Store {
    http: reqwest::Client,
    url: String,
    user: String,
    password: Arc<str>,
    database: String,
    slots: Arc<Semaphore>,
    tail_slots: Arc<Semaphore>,
    query_timeout: Duration,
}

impl Store {
    pub fn new(config: StoreConfig) -> anyhow::Result<Self> {
        anyhow::ensure!(
            config.tail_queries >= 1 && config.tail_queries < config.max_concurrent,
            "the tail queries must be at least 1 and fewer than the concurrent queries"
        );
        Ok(Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(config.query_timeout + Duration::from_secs(2))
                .build()?,
            url: config.url.trim_end_matches('/').to_owned(),
            user: config.user,
            password: config.password.into(),
            database: config.database,
            slots: Arc::new(Semaphore::new(config.max_concurrent - config.tail_queries)),
            tail_slots: Arc::new(Semaphore::new(config.tail_queries)),
            query_timeout: config.query_timeout,
        })
    }

    /// Runs `query` on a request slot and reads its `JSONEachRow` rows.
    pub async fn rows<T: DeserializeOwned>(&self, query: &Query) -> Result<Vec<T>, StoreError> {
        self.on(&self.slots, query).await
    }

    /// [`Self::rows`] on a tail-poll slot.
    pub async fn tail_rows<T: DeserializeOwned>(
        &self,
        query: &Query,
    ) -> Result<Vec<T>, StoreError> {
        self.on(&self.tail_slots, query).await
    }

    async fn on<T: DeserializeOwned>(
        &self,
        slots: &Semaphore,
        query: &Query,
    ) -> Result<Vec<T>, StoreError> {
        let _slot = tokio::time::timeout(SLOT_WAIT, slots.acquire())
            .await
            .map_err(|_| StoreError::Busy)?
            .map_err(|_| StoreError::Unavailable("closed".into()))?;
        self.run(query, self.query_timeout).await
    }

    async fn run<T: DeserializeOwned>(
        &self,
        query: &Query,
        timeout: Duration,
    ) -> Result<Vec<T>, StoreError> {
        let mut params: Vec<(String, String)> = vec![
            ("database".into(), self.database.clone()),
            ("default_format".into(), "JSONEachRow".into()),
            ("wait_end_of_query".into(), "1".into()),
            ("output_format_json_quote_64bit_integers".into(), "0".into()),
            (
                "max_execution_time".into(),
                timeout.as_secs().max(1).to_string(),
            ),
            ("max_result_bytes".into(), MAX_RESULT_BYTES.to_string()),
        ];
        if query.quiet {
            // Only a failure is written to the store's query log.
            params.push((
                "log_queries_min_type".into(),
                "EXCEPTION_BEFORE_START".into(),
            ));
        }
        params.extend(
            query
                .params
                .iter()
                .map(|(name, value)| (format!("param_{name}"), escape_param(value))),
        );
        let mut url = reqwest::Url::parse(&format!("{}/", self.url))
            .map_err(|e| StoreError::Unavailable(format!("store URL: {e}")))?;
        url.query_pairs_mut().extend_pairs(&params);
        let response = self
            .http
            .post(url)
            .timeout(timeout + Duration::from_secs(2))
            .header("X-ClickHouse-User", &self.user)
            .header("X-ClickHouse-Key", &*self.password)
            .body(query.sql.clone())
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    StoreError::Timeout
                } else {
                    StoreError::Unavailable(e.without_url().to_string())
                }
            })?;
        let status = response.status();
        let code_header = response
            .headers()
            .get("x-clickhouse-exception-code")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = dcl_http::read_body_capped(response, MAX_RESPONSE_BYTES)
            .await
            .map_err(|e| {
                if e.to_string().contains("byte cap") {
                    StoreError::TooLarge
                } else {
                    StoreError::Unavailable(format!("reading the response: {e}"))
                }
            })?;
        let text = String::from_utf8_lossy(&body);
        if status != StatusCode::OK || code_header.is_some() {
            let error = classify(exception_code(code_header.as_deref(), &text));
            if let StoreError::Unavailable(reason) = &error {
                tracing::warn!(%status, %reason, "store answered an error");
            }
            return Err(error);
        }
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str(line)
                    .map_err(|e| StoreError::Unavailable(format!("unreadable row: {e}")))
            })
            .collect()
    }

    /// The store answers this process's reader. It takes no query slot, so a busy process still
    /// answers its probe, and logs nothing on success.
    pub async fn ping(&self) -> bool {
        #[derive(serde::Deserialize)]
        struct Ok {
            #[expect(dead_code, reason = "only its presence is read")]
            ok: u8,
        }
        tokio::time::timeout(
            PING_TIMEOUT,
            self.run::<Ok>(&crate::queries::ping(), Duration::from_secs(1)),
        )
        .await
        .is_ok_and(|rows| rows.is_ok_and(|rows| rows.len() == 1))
    }
}

/// A parameter value in the store's escaped text form (how it reads `param_<name>`): a
/// backslash, tab, newline, carriage return or NUL would otherwise be read as an escape or end
/// the value. An `Array(String)` literal is escaped once more the same way and reads back whole.
pub fn escape_param(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exceptions_map_to_what_the_caller_can_do() {
        assert_eq!(
            exception_code(None, "Code: 159. DB::Exception: Timeout exceeded"),
            Some(159)
        );
        assert_eq!(exception_code(Some("202"), ""), Some(202));
        assert_eq!(classify(Some(159)), StoreError::Timeout);
        assert_eq!(classify(Some(241)), StoreError::Timeout);
        assert_eq!(classify(Some(396)), StoreError::TooLarge);
        assert_eq!(ApiError::from(StoreError::TooLarge).status.as_u16(), 422);
        assert_eq!(classify(Some(202)), StoreError::Busy);
        assert!(matches!(classify(Some(516)), StoreError::Unavailable(_)));
        assert!(matches!(classify(None), StoreError::Unavailable(_)));
        let api: ApiError = StoreError::Busy.into();
        assert_eq!((api.status.as_u16(), api.retry_after), (503, Some(1)));
        let api: ApiError = StoreError::Timeout.into();
        assert_eq!(api.status.as_u16(), 504);
        let api: ApiError = StoreError::Unavailable("x".into()).into();
        assert_eq!((api.status.as_u16(), api.retry_after), (503, Some(5)));
    }

    #[test]
    fn parameters_are_sent_escaped() {
        assert_eq!(escape_param("plain 50%_off"), "plain 50%_off");
        assert_eq!(escape_param("a\\b\tc\nd"), "a\\\\b\\tc\\nd");
        assert_eq!(escape_param("['a','b\\'c']"), "['a','b\\\\'c']");
    }
}
