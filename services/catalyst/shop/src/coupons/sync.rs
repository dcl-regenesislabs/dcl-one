//! `coupon-sync`: imports the creator coupons signed on another marketplace
//! (`COUPONS_SYNC_UPSTREAM_URL`, the marketplace API) into `shop.coupons`, so
//! this node's feeds price the sales its creators run there.
//!
//! The upstream only carries the coupons. Each one is checked as
//! `POST /v1/coupons` checks one: the raw body against the creation schema,
//! then [`CouponsComponent::prepare`] (the EIP-712 signature of its signer
//! against one of the chain's CouponManagers, the coupon contract, the
//! network, the discount and the window), the signer as the creator of every
//! collection, and the manager's own answers (the coupon contract allowed,
//! the signature indexes current, not cancelled, uses left). What the
//! upstream says about a coupon beyond the nine creation fields (its id, root,
//! manager or state) is not read. So the upstream can withhold a coupon, never
//! make this node show one its creator did not sign or the manager refuses.
//!
//! The source is the upstream's discounted primary listings
//! (`/v3/catalog/unified?discounted=true&listingType=primary`): every row
//! carries its coupon inline, with the row's chain. One coupon covers many
//! listings, so a candidate is identified by its locally derived key (the
//! hashed signature) and asked about once a pass.
//!
//! **Progress.** `shop.coupon_sync_state` keeps the absolute row of the next
//! unprocessed listing. A tick reads pages from there and gives every row an
//! outcome before moving past it: a coupon the manager refuses, or whose
//! manager read failed, is behind the cursor on the next tick, so it never
//! stalls the rows after it; the next pass asks again. A tick asks the manager
//! about at most `COUPONS_SYNC_VALIDATIONS_PER_RUN` coupons and reads at most
//! `COUPONS_SYNC_PAGES_PER_RUN` pages. A response shorter than the page asked
//! for completes the pass. A dependency outage (the database, or the
//! collections index for a chain this node serves) stops the tick at that
//! row, which the next tick reads again. Each page's ordered listing
//! identities are fingerprinted, so an upstream that answers the same page at
//! another offset (it ignores `skip`) fails the pass instead of looping.
//!
//! **Fencing.** Every write the job makes (each checkpoint and each admitted
//! coupon) checks the lease fence last before its commit
//! (`docs/adr/2026-12-02-fleet-job-lease-fence.md`): a pass that lost its
//! lease stores nothing, and the next holder resumes at the last committed
//! row.
//!
//! **Notifications.** A coupon that took effect more than the favorite
//! producer's announcement age ago has its announcement closed in the
//! transaction that stores it: the upstream already announced it, and
//! history is never announced here. A newer one is left to the producer.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use catalyst_shared::json_number::integral_i64;
use chrono::{DateTime, NaiveDateTime, Utc};
use dcl_metrics::CounterFamily;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};

use super::component::{CouponsComponent, JobAdmission};
use super::contracts::coupon_contracts;
use super::errors::CouponError;
use super::favorites::MAX_ANNOUNCE_AGE_SECS;
use super::schema::validate_creation_schema;
use super::types::CouponCreation;
use crate::jobs::{JobContext, Jobs, PeriodicCfg};
use crate::market::MarketplaceState;
use crate::market::listings::to_seconds;

/// Listings asked for per upstream page (the marketplace API's cap).
pub const PAGE: usize = 1000;
/// A page of a thousand listings with their coupons is well under this.
const BODY_CAP: usize = 16 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const CANDIDATES: CounterFamily<2> = CounterFamily::new(
    "catalyst_coupon_sync_candidates_total",
    "Listings the coupon import read, by outcome and refusal reason.",
    None,
    &["outcome", "reason"],
);
const TICKS: CounterFamily<1> = CounterFamily::new(
    "catalyst_coupon_sync_ticks_total",
    "Coupon import ticks, by result.",
    None,
    &["result"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[CANDIDATES.descriptor, TICKS.descriptor];

/// The upstream's discounted primary listings, a page at a time.
#[async_trait]
pub trait CouponUpstream: Send + Sync {
    /// The raw rows from row `skip`, at most `first` of them, in the
    /// upstream's order.
    async fn page(&self, skip: u64, first: usize) -> Result<Vec<Value>, String>;
}

/// The marketplace API at `base`, through the node's outbound client (the
/// trades mirror's fetch: publicly routable hosts only, a bounded body,
/// transient failures retried).
pub struct HttpUpstream {
    state: Arc<MarketplaceState>,
    base: String,
}

impl HttpUpstream {
    pub fn new(state: Arc<MarketplaceState>, base: &str) -> Self {
        Self {
            state,
            base: base.trim_end_matches('/').to_string(),
        }
    }
}

#[async_trait]
impl CouponUpstream for HttpUpstream {
    async fn page(&self, skip: u64, first: usize) -> Result<Vec<Value>, String> {
        let url = format!(
            "{}/v3/catalog/unified?discounted=true&listingType=primary&first={first}&skip={skip}",
            self.base
        );
        let (body, _) =
            crate::market::trades::fetch_json(&self.state, &url, BODY_CAP, REQUEST_TIMEOUT).await?;
        match body {
            Value::Object(mut answer) => match answer.remove("data") {
                Some(Value::Array(rows)) => Ok(rows),
                _ => Err("the listings answer has no data list".to_string()),
            },
            _ => Err("the listings answer has no data list".to_string()),
        }
    }
}

/// The per-tick budget; `None` is unbounded.
#[derive(Clone, Copy, Debug, Default)]
pub struct Budget {
    pub pages: Option<usize>,
    pub validations: Option<usize>,
}

impl Budget {
    pub fn from_settings(pages: usize, validations: usize) -> Self {
        Self {
            pages: (pages > 0).then_some(pages),
            validations: (validations > 0).then_some(validations),
        }
    }
}

/// What a tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub pages: usize,
    pub rows: usize,
    pub validations: usize,
    pub imported: usize,
    pub held: usize,
    pub refused: usize,
    pub retry: usize,
    pub no_rpc: usize,
    pub duplicates: usize,
    pub no_coupon: usize,
    /// The pass ended with this tick (its last page was short).
    pub completed: bool,
    /// The tick stopped on its budget, with rows left.
    pub partial: bool,
}

#[derive(Debug)]
pub enum SyncError {
    /// An upstream page could not be read; the cursor stays.
    Upstream(String),
    /// The database or the collections index is down; the cursor stays at
    /// the row that needed it.
    Outage(String),
    /// Another process holds the lease now; nothing more is stored.
    Fenced(String),
    /// The pass ended failed: the upstream answered more rows than asked, or
    /// the same listings at another offset.
    Failed(String),
    Db(sqlx::Error),
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SyncError::Upstream(why) => write!(f, "upstream page failed: {why}"),
            SyncError::Outage(why) => write!(f, "dependency unavailable: {why}"),
            SyncError::Fenced(why) => write!(f, "lease lost: {why}"),
            SyncError::Failed(why) => write!(f, "pass failed: {why}"),
            SyncError::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<sqlx::Error> for SyncError {
    fn from(e: sqlx::Error) -> Self {
        SyncError::Db(e)
    }
}

/// `shop.coupon_sync_state`: the pass and its cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncState {
    pub upstream_url: String,
    pub pass: i64,
    pub next_row: i64,
    pub started_at: Option<NaiveDateTime>,
    pub completed_at: Option<NaiveDateTime>,
    pub failed: bool,
    pub partial: bool,
    pub last_page_skip: Option<i64>,
    pub last_page_fingerprint: Option<String>,
    /// The candidate keys the manager was asked about this pass.
    pub attempted: Vec<String>,
    pub rows: i64,
    pub candidates: i64,
    pub imported: i64,
    pub held: i64,
    pub refused: i64,
    pub retry: i64,
    pub no_rpc: i64,
    pub last_error: Option<String>,
}

impl SyncState {
    fn fresh(upstream_url: &str) -> Self {
        Self {
            upstream_url: upstream_url.to_string(),
            ..Self::default()
        }
    }

    fn in_progress(&self) -> bool {
        self.started_at.is_some() && self.completed_at.is_none()
    }

    fn start_pass(&mut self, now: NaiveDateTime) {
        *self = Self {
            upstream_url: std::mem::take(&mut self.upstream_url),
            pass: self.pass + 1,
            started_at: Some(now),
            ..Self::default()
        };
    }
}

const STATE_COLUMNS: &str = "upstream_url, pass, next_row, started_at, completed_at, failed, partial, \
     last_page_skip, last_page_fingerprint, attempted, rows, candidates, imported, held, refused, \
     retry, no_rpc, last_error";

pub async fn load_state(pool: &PgPool) -> Result<Option<SyncState>, sqlx::Error> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {STATE_COLUMNS} FROM shop.coupon_sync_state WHERE id = 1"
    )))
    .fetch_optional(pool)
    .await?;
    row.map(|r| {
        Ok(SyncState {
            upstream_url: r.try_get("upstream_url")?,
            pass: r.try_get("pass")?,
            next_row: r.try_get("next_row")?,
            started_at: r.try_get("started_at")?,
            completed_at: r.try_get("completed_at")?,
            failed: r.try_get("failed")?,
            partial: r.try_get("partial")?,
            last_page_skip: r.try_get("last_page_skip")?,
            last_page_fingerprint: r.try_get("last_page_fingerprint")?,
            attempted: r.try_get("attempted")?,
            rows: r.try_get("rows")?,
            candidates: r.try_get("candidates")?,
            imported: r.try_get("imported")?,
            held: r.try_get("held")?,
            refused: r.try_get("refused")?,
            retry: r.try_get("retry")?,
            no_rpc: r.try_get("no_rpc")?,
            last_error: r.try_get("last_error")?,
        })
    })
    .transpose()
}

/// Writes the state in its own transaction, checking the lease fence last
/// before the commit.
async fn save_state(
    pool: &PgPool,
    state: &SyncState,
    ctx: Option<&JobContext>,
) -> Result<(), SyncError> {
    let mut tx = pool.begin().await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.coupon_sync_state (id, {STATE_COLUMNS}, updated_at) \
         VALUES (1, $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, \
                 timezone('UTC', now())) \
         ON CONFLICT (id) DO UPDATE SET \
           upstream_url = EXCLUDED.upstream_url, pass = EXCLUDED.pass, next_row = EXCLUDED.next_row, \
           started_at = EXCLUDED.started_at, completed_at = EXCLUDED.completed_at, \
           failed = EXCLUDED.failed, partial = EXCLUDED.partial, \
           last_page_skip = EXCLUDED.last_page_skip, \
           last_page_fingerprint = EXCLUDED.last_page_fingerprint, attempted = EXCLUDED.attempted, \
           rows = EXCLUDED.rows, candidates = EXCLUDED.candidates, imported = EXCLUDED.imported, \
           held = EXCLUDED.held, refused = EXCLUDED.refused, retry = EXCLUDED.retry, \
           no_rpc = EXCLUDED.no_rpc, last_error = EXCLUDED.last_error, \
           updated_at = EXCLUDED.updated_at"
    )))
    .bind(&state.upstream_url)
    .bind(state.pass)
    .bind(state.next_row)
    .bind(state.started_at)
    .bind(state.completed_at)
    .bind(state.failed)
    .bind(state.partial)
    .bind(state.last_page_skip)
    .bind(&state.last_page_fingerprint)
    .bind(&state.attempted)
    .bind(state.rows)
    .bind(state.candidates)
    .bind(state.imported)
    .bind(state.held)
    .bind(state.refused)
    .bind(state.retry)
    .bind(state.no_rpc)
    .bind(&state.last_error)
    .execute(&mut *tx)
    .await?;
    // Only a lease another acquisition claimed is `Fenced`; a check that failed is a database
    // error, which the job reports (and backs off on), never a handoff.
    if let Some(ctx) = ctx {
        ctx.check_fence(&mut tx).await.map_err(|e| match e {
            crate::jobs::FenceError::Database(db) => SyncError::Db(db),
            stale @ crate::jobs::FenceError::Fenced { .. } => SyncError::Fenced(stale.to_string()),
        })?;
    }
    tx.commit().await?;
    Ok(())
}

/// A listing's identity: its trade, else its chain, contract and item.
fn identity(row: &Value) -> String {
    if let Some(trade) = row
        .get("tradeId")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
    {
        return trade.to_string();
    }
    let chain = row.get("chainId").map(Value::to_string).unwrap_or_default();
    let contract = row
        .get("contractAddress")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let item = row.get("itemId").map(Value::to_string).unwrap_or_default();
    format!("{chain}-{contract}-{item}")
}

/// The page's ordered listing identities, hashed.
pub fn fingerprint(rows: &[Value]) -> String {
    let joined = rows.iter().map(identity).collect::<Vec<_>>().join("\n");
    hex::encode(alloy_primitives::keccak256(joined.as_bytes()))
}

/// The `checks` fields the coupon's signature covers. Anything else the
/// upstream adds (an `allowedProof`, which no coupon signs) is never stored.
const SIGNED_CHECKS: [&str; 8] = [
    "uses",
    "expiration",
    "effective",
    "salt",
    "contractSignatureIndex",
    "signerSignatureIndex",
    "allowedRoot",
    "externalChecks",
];

/// A hex word as it was signed: a `bytes32` left-padded, lowercase, so `0x`
/// alone is the zero word, as the signer reads it. Anything that isn't hex of
/// at most 32 bytes is kept as sent, for the checks to refuse.
fn signed_word(value: &Value) -> Value {
    let Some(text) = value.as_str() else {
        return value.clone();
    };
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if digits.len() > 64 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return value.clone();
    }
    Value::String(format!("0x{:0>64}", digits.to_ascii_lowercase()))
}

/// A time as it was signed: read by the POST's integral-number rules (`1`,
/// `1.0` and `1e0` are one value), then as the signer reads it ([`to_seconds`]:
/// whole seconds, 0 before the epoch), in the milliseconds the creation body
/// carries. A value those rules refuse is kept as sent, for the schema check
/// to refuse.
fn signed_time(value: &Value) -> Value {
    match integral_i64(value) {
        Ok(ms) => Value::from(to_seconds(ms).saturating_mul(1000)),
        Err(_) => value.clone(),
    }
}

/// `checks` holding only what the signature covers, each in its signed form.
fn signed_checks(checks: &Value) -> Value {
    let Some(sent) = checks.as_object() else {
        return checks.clone();
    };
    let mut kept = Map::new();
    for name in SIGNED_CHECKS {
        let Some(value) = sent.get(name) else {
            continue;
        };
        let value = match name {
            "salt" | "allowedRoot" => signed_word(value),
            "effective" | "expiration" => signed_time(value),
            _ => value.clone(),
        };
        kept.insert(name.to_string(), value);
    }
    Value::Object(kept)
}

/// The creation body a row's inline coupon makes, exactly the fields
/// `POST /v1/coupons` takes: the chain and network from the row, the rest
/// from the coupon, its `checks` reduced to what the signature covers in the
/// form it was signed in, so what is stored and served is what the creator
/// signed. A missing field is left out, for the schema check to refuse.
pub fn project(row: &Value) -> Option<Value> {
    let coupon = row.get("coupon")?.as_object()?;
    let checks = coupon.get("checks").map(signed_checks);
    let mut body = Map::new();
    for (to, value) in [
        ("signer", coupon.get("signer")),
        ("chainId", row.get("chainId")),
        ("network", row.get("network")),
        ("checks", checks.as_ref()),
        ("couponAddress", coupon.get("couponAddress")),
        ("discountType", coupon.get("discountType")),
        ("discount", coupon.get("discount")),
        ("collections", coupon.get("collections")),
        ("signature", coupon.get("signature")),
    ] {
        if let Some(value) = value {
            body.insert(to.to_string(), value.clone());
        }
    }
    Some(Value::Object(body))
}

#[derive(Debug)]
enum Outcome {
    NoCoupon,
    Duplicate,
    NoRpc,
    /// Refused before the manager was asked.
    Refused(&'static str),
    Held {
        asked: bool,
    },
    Imported,
    /// The manager refused it.
    RefusedByManager(&'static str),
    /// A manager read failed for this coupon alone.
    Retry,
    Outage(String),
    Fenced(String),
}

impl Outcome {
    fn asked_manager(&self) -> bool {
        matches!(
            self,
            Outcome::Imported
                | Outcome::Held { asked: true }
                | Outcome::RefusedByManager(_)
                | Outcome::Retry
        )
    }

    fn labels(&self) -> (&'static str, &'static str) {
        match self {
            Outcome::NoCoupon => ("no_coupon", ""),
            Outcome::Duplicate => ("duplicate", ""),
            Outcome::NoRpc => ("no_rpc", ""),
            Outcome::Refused(why) | Outcome::RefusedByManager(why) => ("refused", why),
            Outcome::Held { .. } => ("held", ""),
            Outcome::Imported => ("imported", ""),
            Outcome::Retry => ("retry", ""),
            Outcome::Outage(_) => ("outage", ""),
            Outcome::Fenced(_) => ("fenced", ""),
        }
    }
}

fn naive_from_ms(ms: i64) -> Option<NaiveDateTime> {
    DateTime::<Utc>::from_timestamp_millis(ms).map(|t| t.naive_utc())
}

/// Everything a tick needs besides the upstream.
pub struct Tick<'a> {
    pub component: &'a CouponsComponent,
    pub pool: &'a PgPool,
    pub upstream: &'a dyn CouponUpstream,
    pub upstream_url: &'a str,
    /// Listings asked for per page ([`PAGE`] in production).
    pub page_size: usize,
    /// Whether a `TRADE_RPC_URLS` entry serves this chain.
    pub serves_chain: &'a (dyn Fn(i64) -> bool + Sync),
    pub budget: Budget,
    pub ctx: Option<&'a JobContext>,
    /// The clock, in unix milliseconds: read at each candidate's validation.
    pub now_ms: &'a (dyn Fn() -> i64 + Sync),
}

impl Tick<'_> {
    fn now(&self) -> NaiveDateTime {
        naive_from_ms((self.now_ms)()).unwrap_or_default()
    }

    async fn save(&self, state: &SyncState) -> Result<(), SyncError> {
        save_state(self.pool, state, self.ctx).await
    }

    async fn fail(&self, state: &mut SyncState, why: String) -> SyncError {
        TICKS.handle(["failed"]).increment(1);
        state.failed = true;
        state.completed_at = Some(self.now());
        state.last_error = Some(why.clone());
        match self.save(state).await {
            Ok(()) => SyncError::Failed(why),
            Err(e) => e,
        }
    }

    /// One tick: resume the pass at its cursor (or start the next one) and
    /// walk rows until the pass completes or the budget is spent.
    pub async fn run(&self) -> Result<TickReport, SyncError> {
        let mut state = match load_state(self.pool).await? {
            Some(s) if s.upstream_url == self.upstream_url => s,
            Some(_) => {
                tracing::warn!(
                    "coupon sync: upstream changed; a new pass starts from the first row"
                );
                SyncState::fresh(self.upstream_url)
            }
            None => SyncState::fresh(self.upstream_url),
        };
        if !state.in_progress() {
            state.start_pass(self.now());
            self.save(&state).await?;
        }
        let mut report = TickReport::default();
        let mut pages_left = self.budget.pages;
        let mut validations_left = self.budget.validations;
        let mut seen: HashSet<String> = state.attempted.iter().cloned().collect();
        loop {
            // A spent budget of either kind stops before another page is asked for: a page read now
            // would be thrown away, and a failed read would turn a tick that ended on its budget into
            // an error.
            if pages_left == Some(0) || validations_left == Some(0) {
                return self.stop_partial(&mut state, report).await;
            }
            let skip = state.next_row;
            let rows = match self
                .upstream
                .page(u64::try_from(skip).unwrap_or_default(), self.page_size)
                .await
            {
                Ok(rows) => rows,
                Err(why) => {
                    state.last_error = Some(why.clone());
                    self.save(&state).await?;
                    TICKS.handle(["failed"]).increment(1);
                    return Err(SyncError::Upstream(why));
                }
            };
            pages_left = pages_left.map(|n| n - 1);
            report.pages += 1;
            if rows.len() > self.page_size {
                let why = format!(
                    "the upstream answered {} rows for a page of {}",
                    rows.len(),
                    self.page_size
                );
                return Err(self.fail(&mut state, why).await);
            }
            if !rows.is_empty() {
                let print = fingerprint(&rows);
                // Compared only where the page after a whole one was asked for: a tick resuming
                // inside a page reads an overlapping window, which listings added ahead can make
                // read the same without the upstream ignoring anything.
                let page = i64::try_from(self.page_size).unwrap_or(i64::MAX);
                let after_whole_page = state
                    .last_page_skip
                    .is_some_and(|prev| skip >= prev.saturating_add(page));
                if after_whole_page
                    && state.last_page_fingerprint.as_deref() == Some(print.as_str())
                {
                    let why = format!(
                        "the upstream answered the listings of row {} again at row {skip}: it ignores skip",
                        state.last_page_skip.unwrap_or_default()
                    );
                    return Err(self.fail(&mut state, why).await);
                }
                state.last_page_skip = Some(skip);
                state.last_page_fingerprint = Some(print);
            }
            let short = rows.len() < self.page_size;
            for row in &rows {
                if validations_left == Some(0) {
                    return self.stop_partial(&mut state, report).await;
                }
                let outcome = self.process(row, &mut seen, &mut state).await;
                let (label, reason) = outcome.labels();
                CANDIDATES.handle([label, reason]).increment(1);
                match outcome {
                    Outcome::Outage(why) => {
                        state.last_error = Some(why.clone());
                        self.save(&state).await?;
                        TICKS.handle(["failed"]).increment(1);
                        return Err(SyncError::Outage(why));
                    }
                    Outcome::Fenced(why) => return Err(SyncError::Fenced(why)),
                    ref other => {
                        let asked = other.asked_manager();
                        state.next_row += 1;
                        state.rows += 1;
                        report.rows += 1;
                        match other {
                            Outcome::NoCoupon => report.no_coupon += 1,
                            Outcome::Duplicate => report.duplicates += 1,
                            Outcome::NoRpc => {
                                report.no_rpc += 1;
                                state.no_rpc += 1;
                            }
                            Outcome::Refused(_) | Outcome::RefusedByManager(_) => {
                                report.refused += 1;
                                state.refused += 1;
                            }
                            Outcome::Held { .. } => {
                                report.held += 1;
                                state.held += 1;
                            }
                            Outcome::Imported => {
                                report.imported += 1;
                                state.imported += 1;
                            }
                            Outcome::Retry => {
                                report.retry += 1;
                                state.retry += 1;
                                state.partial = true;
                            }
                            Outcome::Outage(_) | Outcome::Fenced(_) => {}
                        }
                        if asked {
                            report.validations += 1;
                            validations_left = validations_left.map(|n| n - 1);
                            self.save(&state).await?;
                        }
                    }
                }
            }
            if short {
                state.completed_at = Some(self.now());
                state.last_error = None;
                self.save(&state).await?;
                report.completed = true;
                TICKS.handle(["completed"]).increment(1);
                return Ok(report);
            }
            self.save(&state).await?;
        }
    }

    async fn stop_partial(
        &self,
        state: &mut SyncState,
        mut report: TickReport,
    ) -> Result<TickReport, SyncError> {
        state.partial = true;
        self.save(state).await?;
        report.partial = true;
        TICKS.handle(["partial"]).increment(1);
        Ok(report)
    }

    /// One row's outcome. `seen` holds the keys asked about this pass.
    async fn process(
        &self,
        row: &Value,
        seen: &mut HashSet<String>,
        state: &mut SyncState,
    ) -> Outcome {
        let Some(raw) = project(row) else {
            return Outcome::NoCoupon;
        };
        if let Err(e) = validate_creation_schema(&raw) {
            return Outcome::Refused(e.reason());
        }
        let creation: CouponCreation = match serde_json::from_value(raw) {
            Ok(c) => c,
            Err(_) => return Outcome::Refused("schema"),
        };
        state.candidates += 1;
        let now_ms = (self.now_ms)();
        let signer = creation.signer.clone();
        let prepared = match CouponsComponent::prepare(creation, &signer, now_ms) {
            Ok(p) => p,
            Err(e) => return Outcome::Refused(e.reason()),
        };
        let key = prepared.hashed_signature.clone();
        if seen.contains(&key) {
            return Outcome::Duplicate;
        }
        // A chain no endpoint serves is never asked, nor its catalogue read.
        if coupon_contracts(prepared.creation.chain_id).is_empty()
            || !(self.serves_chain)(prepared.creation.chain_id)
        {
            seen.insert(key);
            return Outcome::NoRpc;
        }
        match self.component.is_held(&prepared).await {
            Ok(true) => {
                seen.insert(key);
                return Outcome::Held { asked: false };
            }
            Ok(false) => {}
            Err(e) => return Outcome::Outage(e.to_string()),
        }
        match self.component.check_creator(&prepared).await {
            Ok(()) => {}
            Err(CouponError::CatalogueUnavailable(why)) => return Outcome::Outage(why),
            Err(CouponError::Db(e)) => return Outcome::Outage(e.to_string()),
            Err(e) => {
                seen.insert(key);
                return Outcome::Refused(e.reason());
            }
        }
        let admission = JobAdmission {
            ctx: self.ctx,
            close_announcement_before: naive_from_ms(
                now_ms - i64::from(MAX_ANNOUNCE_AGE_SECS) * 1000,
            ),
        };
        let outcome = match self
            .component
            .admit(prepared, now_ms, Some(&admission))
            .await
        {
            Ok(_) => Outcome::Imported,
            Err(CouponError::Duplicate) => Outcome::Held { asked: true },
            Err(CouponError::Fenced(why)) => return Outcome::Fenced(why),
            Err(CouponError::Db(e)) => return Outcome::Outage(e.to_string()),
            Err(CouponError::Internal(why)) => {
                tracing::debug!(error = %why, "coupon sync: a manager read failed; next pass retries it");
                Outcome::Retry
            }
            Err(e) => {
                tracing::debug!(reason = e.reason(), error = %e, "coupon sync: the manager refused a coupon");
                Outcome::RefusedByManager(e.reason())
            }
        };
        seen.insert(key.clone());
        state.attempted.push(key);
        outcome
    }
}

/// Attaches `coupon-sync` when an upstream is set, this node accepts data
/// writes and a `TRADE_RPC_URLS` entry serves a coupon chain.
pub fn spawn_job(state: &Arc<MarketplaceState>, jobs: &Jobs) {
    let Some(upstream_url) = state.settings.coupons_sync_upstream_url.clone() else {
        return;
    };
    if !state.settings.data_writes_enabled {
        tracing::info!(
            "COUPONS_SYNC_UPSTREAM_URL is set but DATA_WRITES_ENABLED is off: coupon-sync is off"
        );
        return;
    }
    if !super::serves_a_coupon_chain(state) {
        tracing::info!(
            "no TRADE_RPC_URLS entry serves a coupon chain: coupon-sync is off; no coupon can be checked"
        );
        return;
    }
    let state = state.clone();
    let interval = state.settings.coupons_sync_interval;
    jobs.spawn_periodic_leased(
        "coupon-sync",
        PeriodicCfg::every(interval)
            .with_jitter(Duration::from_secs(30))
            .with_error_backoff(Duration::from_secs(1800)),
        move |ctx| {
            let state = state.clone();
            let upstream_url = upstream_url.clone();
            async move {
                let upstream = HttpUpstream::new(state.clone(), &upstream_url);
                let component = state.coupons();
                let rpc = state.settings.market.trade_rpc_urls.clone();
                let serves = move |chain: i64| rpc.for_chain(chain).is_some();
                let now = || Utc::now().timestamp_millis();
                let tick = Tick {
                    component: &component,
                    pool: &state.pool,
                    upstream: &upstream,
                    upstream_url: &upstream_url,
                    page_size: PAGE,
                    serves_chain: &serves,
                    budget: Budget::from_settings(
                        state.settings.coupons_sync_pages_per_run,
                        state.settings.coupons_sync_validations_per_run,
                    ),
                    ctx: Some(&ctx),
                    now_ms: &now,
                };
                match tick.run().await {
                    Ok(r) => {
                        ctx.progress(format!(
                            "pages {} rows {} imported {} held {} refused {} retry {} no_rpc {}{}",
                            r.pages,
                            r.rows,
                            r.imported,
                            r.held,
                            r.refused,
                            r.retry,
                            r.no_rpc,
                            if r.completed {
                                " (pass complete)"
                            } else if r.partial {
                                " (partial)"
                            } else {
                                ""
                            }
                        ));
                        Ok(())
                    }
                    Err(SyncError::Fenced(why)) => {
                        tracing::info!(reason = %why, "coupon sync: lease moved; this pass stops");
                        Ok(())
                    }
                    Err(e) => Err(anyhow::anyhow!("{e}")),
                }
            }
        },
    );
}

#[cfg(test)]
#[path = "sync_tests.rs"]
mod tests;
