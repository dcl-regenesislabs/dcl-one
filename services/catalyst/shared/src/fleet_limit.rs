//! [`FleetLimiter`]: a per-key token bucket every process of a node shares.
//!
//! Two tiers. The process's own [`RateLimiter`] answers first, at the full
//! budget, so a flood past one process's budget is refused in memory and
//! never reaches the database. A spend it admits is then charged to the
//! key's row of `ops.rate_limit_buckets`, which holds the same bucket for
//! every process: `full_at`, the time the bucket is back to full. One
//! conditional upsert charges it. A refused spend leaves the row as it was;
//! its statement still locks the row, which the database records. The table
//! is unlogged, so a spend waits for no write-ahead log flush.
//!
//! The shared tier never makes a request fail that the process's own tier
//! admits for any reason but the budget: a store that errors or does not
//! answer within [`STORE_DEADLINE`] leaves the local answer standing and
//! counts [`STORE_UNAVAILABLE`]. A key the shared tier refuses keeps its
//! local charge, so repeated attempts are refused in memory.
//!
//! A caller that already holds a connection spends and refunds on it
//! ([`FleetLimiter::reserve_on`], [`FleetReceipt::refund_on`]) instead of
//! waiting for a second one of the same pool; a caller that holds none and
//! should not wait for the store refunds in a task of its own
//! ([`FleetReceipt::refund_in_background`]).
//!
//! [`hold`] is the same store for an action that names several keys and may
//! happen once per key per window: it holds all of them in one statement or
//! none, and its caller keeps its own limit in front of it.

use std::time::Duration;

use chrono::NaiveDateTime;
use sqlx::{PgConnection, PgExecutor, PgPool};

use crate::limits::{RateLimitDenial, RateLimitReceipt, RateLimiter};

/// How long a spend waits for the shared tier, pool wait included, before
/// the local answer stands.
pub const STORE_DEADLINE: Duration = Duration::from_millis(250);
/// The sweep's pause and the rows one pass deletes at most.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(5);
pub const SWEEP_JOB: &str = "fleet-rate-limit-sweep";
const SWEEP_BATCH: i64 = 1000;
/// The schema's bounds on a row's names.
const MAX_SCOPE_BYTES: usize = 64;
const MAX_KEY_BYTES: usize = 512;

const STORE_UNAVAILABLE: &str = "fleet_rate_limit_store_unavailable_total";
const STORE_UNAVAILABLE_COUNTER: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    STORE_UNAVAILABLE,
    "Spends a process admitted on its own budget because the shared rate limit store failed or missed its deadline.",
    Some(dcl_metrics::Unit::Count),
    &["scope"],
);
const SHARED_DENIALS: &str = "fleet_rate_limit_shared_denials_total";
const SHARED_DENIALS_COUNTER: dcl_metrics::CounterFamily<1> = dcl_metrics::CounterFamily::new(
    SHARED_DENIALS,
    "Spends the shared rate limit refused after the process's own budget admitted them.",
    Some(dcl_metrics::Unit::Count),
    &["scope"],
);
pub const FAMILIES: &[dcl_metrics::Descriptor] = &[
    STORE_UNAVAILABLE_COUNTER.descriptor,
    SHARED_DENIALS_COUNTER.descriptor,
];

/// `capacity` tokens per `per` for each key of `scope`, across the fleet.
pub struct FleetLimiter {
    scope: &'static str,
    capacity: u32,
    window_micros: i64,
    local: RateLimiter,
    store_deadline: Duration,
}

/// The shared charge of a spend: the row, what one refund gives back and
/// when the charge alone would have refilled.
struct SharedCharge {
    key: String,
    cost_micros: i64,
    paid_by: NaiveDateTime,
}

/// A successful spend. Dropping the receipt keeps the charge; a caller may
/// refund it once when the work is known to have failed.
#[must_use = "drop the receipt to keep the charge, or refund it once"]
pub struct FleetReceipt<'a> {
    limiter: &'a FleetLimiter,
    local: RateLimitReceipt<'a>,
    shared: Option<SharedCharge>,
}

impl std::fmt::Debug for FleetReceipt<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FleetReceipt").finish_non_exhaustive()
    }
}

impl FleetReceipt<'_> {
    /// Gives the spend back to both tiers: the part of it that has not
    /// refilled yet. A shared refund that fails leaves the charge.
    pub async fn refund(self, pool: &PgPool) {
        if let Some((scope, deadline, charge)) = self.refund_local() {
            refund_shared(pool, scope, deadline, charge).await;
        }
    }

    /// [`Self::refund`] on a connection the caller holds, outside a
    /// transaction: a refund inside one is undone with it.
    pub async fn refund_on(self, conn: &mut PgConnection) {
        if let Some((scope, deadline, charge)) = self.refund_local() {
            refund_shared(conn, scope, deadline, charge).await;
        }
    }

    /// [`Self::refund`] without waiting for the store: the process's own
    /// tier is refunded now and the shared one in a task, so the caller
    /// neither holds its response for the store nor loses the refund when
    /// its own future is dropped.
    pub fn refund_in_background(self, pool: &PgPool) {
        if let Some((scope, deadline, charge)) = self.refund_local() {
            let pool = pool.clone();
            crate::task::spawn(async move { refund_shared(&pool, scope, deadline, charge).await });
        }
    }

    fn refund_local(self) -> Option<(&'static str, Duration, SharedCharge)> {
        self.local.refund();
        self.shared
            .map(|charge| (self.limiter.scope, self.limiter.store_deadline, charge))
    }
}

async fn refund_shared<'e>(
    store: impl PgExecutor<'e>,
    scope: &'static str,
    deadline: Duration,
    charge: SharedCharge,
) {
    let refund = sqlx::query(
        "UPDATE ops.rate_limit_buckets b \
         SET full_at = greatest( \
             b.full_at - least($3 * interval '1 microsecond', \
                               greatest($4 - clock.at, interval '0')), \
             clock.at) \
         FROM (SELECT timezone('UTC', clock_timestamp()) AS at) clock \
         WHERE b.scope = $1 AND b.key = $2 AND b.full_at > clock.at",
    )
    .bind(scope)
    .bind(&charge.key)
    .bind(charge.cost_micros)
    .bind(charge.paid_by)
    .execute(store);
    match tokio::time::timeout(deadline, refund).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => tracing::warn!(scope, %error, "shared rate limit refund failed"),
        Err(_) => tracing::warn!(scope, "shared rate limit refund missed its deadline"),
    }
}

impl FleetLimiter {
    /// `scope` names the limit in the store and in the metrics: a fixed
    /// name of at most 64 bytes, distinct for each limit.
    pub fn new(scope: &'static str, capacity: u32, per: Duration) -> Self {
        assert!(
            !scope.is_empty() && scope.len() <= MAX_SCOPE_BYTES,
            "rate limit scope {scope:?} is empty or longer than {MAX_SCOPE_BYTES} bytes"
        );
        Self {
            scope,
            capacity,
            window_micros: i64::try_from(per.as_micros()).unwrap_or(i64::MAX).max(1),
            local: RateLimiter::new(capacity, per),
            store_deadline: STORE_DEADLINE,
        }
    }

    /// Sets the local tier's key cap before the limiter is used.
    pub fn with_max_buckets(mut self, max_buckets: usize) -> Self {
        self.local = self.local.with_max_buckets(max_buckets);
        self
    }

    /// Waits up to `deadline` for the shared tier, spends and refunds alike,
    /// instead of [`STORE_DEADLINE`]: for a test that asserts what the shared
    /// tier decides, on a runner whose store can answer slower than the
    /// production deadline allows.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_store_deadline(mut self, deadline: Duration) -> Self {
        self.store_deadline = deadline;
        self
    }

    /// Spends `cost` tokens of `key`, or says how long to wait. A zero cost
    /// spends nothing; a cost past the capacity can never succeed.
    pub async fn reserve(
        &self,
        pool: &PgPool,
        key: &str,
        cost: u32,
    ) -> Result<FleetReceipt<'_>, RateLimitDenial> {
        self.reserve_at(pool, key, cost, None).await
    }

    /// [`Self::reserve`] on a connection the caller holds, so the spend
    /// waits for no second connection. The caller spends outside a
    /// transaction: a charge inside one is undone if it rolls back. A spend
    /// that misses [`STORE_DEADLINE`] leaves the connection usable; its next
    /// statement first waits for the abandoned one to finish.
    pub async fn reserve_on(
        &self,
        conn: &mut PgConnection,
        key: &str,
        cost: u32,
    ) -> Result<FleetReceipt<'_>, RateLimitDenial> {
        self.reserve_at(conn, key, cost, None).await
    }

    /// Whether this process's own bucket would refuse the next one-token
    /// attempt of `key`, without spending and without reading the store: a
    /// refusal a caller can give before it takes a connection. `false` says
    /// nothing about the shared bucket; the spend decides.
    pub fn is_rate_limited(&self, key: &str) -> bool {
        self.local.is_rate_limited(key)
    }

    /// Whether one token of `key` was spent.
    pub async fn allow(&self, pool: &PgPool, key: &str) -> bool {
        self.reserve(pool, key, 1).await.is_ok()
    }

    async fn reserve_at<'e>(
        &self,
        store: impl PgExecutor<'e>,
        key: &str,
        cost: u32,
        now: Option<NaiveDateTime>,
    ) -> Result<FleetReceipt<'_>, RateLimitDenial> {
        let local = self.local.reserve(key, cost)?;
        let key = key.to_ascii_lowercase();
        if cost == 0 || key.len() > MAX_KEY_BYTES {
            // The local tier shares overflow buckets among keys it cannot
            // hold; a key the store cannot name is bounded by that tier alone.
            return Ok(FleetReceipt {
                limiter: self,
                local,
                shared: None,
            });
        }
        let cost_micros = self.cost_micros(cost);
        let charge = tokio::time::timeout(
            self.store_deadline,
            self.charge(store, &key, cost_micros, now),
        )
        .await;
        let shared = match charge {
            Ok(Ok(Charge::Spent { at })) => Some(SharedCharge {
                key,
                cost_micros,
                paid_by: at + chrono::Duration::microseconds(cost_micros),
            }),
            Ok(Ok(Charge::Refused { retry_after })) => {
                SHARED_DENIALS_COUNTER.handle([self.scope]).increment(1);
                // The local charge stays: further attempts of this key are
                // refused in memory until this process's bucket refills.
                drop(local);
                return Err(RateLimitDenial::RetryAfter(retry_after));
            }
            Ok(Err(error)) => {
                tracing::warn!(scope = self.scope, %error, "shared rate limit store failed; the process's own budget applies");
                self.unavailable();
                None
            }
            Err(_) => {
                tracing::warn!(
                    scope = self.scope,
                    "shared rate limit store missed its deadline; the process's own budget applies"
                );
                self.unavailable();
                None
            }
        };
        Ok(FleetReceipt {
            limiter: self,
            local,
            shared,
        })
    }

    fn unavailable(&self) {
        STORE_UNAVAILABLE_COUNTER.handle([self.scope]).increment(1);
    }

    /// The refill time of `cost` tokens, rounded up to a microsecond.
    fn cost_micros(&self, cost: u32) -> i64 {
        let micros = (u128::from(self.window_micros.unsigned_abs()) * u128::from(cost))
            .div_ceil(u128::from(self.capacity.max(1)));
        i64::try_from(micros).unwrap_or(i64::MAX)
    }

    /// One statement: the row moves only when the spend fits, on the row
    /// version the statement locked, so concurrent processes share one
    /// budget. `held` is the bucket as the statement's snapshot saw it, for
    /// the wait a refusal names.
    async fn charge<'e>(
        &self,
        store: impl PgExecutor<'e>,
        key: &str,
        cost_micros: i64,
        now: Option<NaiveDateTime>,
    ) -> Result<Charge, sqlx::Error> {
        let (spent, held, at): (Option<NaiveDateTime>, Option<NaiveDateTime>, NaiveDateTime) =
            sqlx::query_as(
                "WITH clock AS ( \
                   SELECT COALESCE($5::timestamp, timezone('UTC', clock_timestamp())) AS at \
                 ), spent AS ( \
                   INSERT INTO ops.rate_limit_buckets AS b (scope, key, full_at) \
                   SELECT $1, $2, at + $3 * interval '1 microsecond' FROM clock \
                   ON CONFLICT (scope, key) DO UPDATE \
                     SET full_at = greatest(b.full_at, (SELECT at FROM clock)) \
                                   + $3 * interval '1 microsecond' \
                     WHERE greatest(b.full_at, (SELECT at FROM clock)) \
                           + $3 * interval '1 microsecond' \
                           <= (SELECT at FROM clock) + $4 * interval '1 microsecond' \
                   RETURNING full_at \
                 ) \
                 SELECT (SELECT full_at FROM spent), \
                        (SELECT full_at FROM ops.rate_limit_buckets \
                         WHERE scope = $1 AND key = $2), \
                        (SELECT at FROM clock)",
            )
            .bind(self.scope)
            .bind(key)
            .bind(cost_micros)
            .bind(self.window_micros)
            .bind(now)
            .fetch_one(store)
            .await?;
        if spent.is_some() {
            return Ok(Charge::Spent { at });
        }
        // Without a held row the refusal raced a concurrent first spend;
        // the spend's own refill time is then the shortest honest wait.
        let over = held.map_or(cost_micros, |held| {
            (held.max(at) - at)
                .num_microseconds()
                .unwrap_or(i64::MAX)
                .saturating_add(cost_micros)
                .saturating_sub(self.window_micros)
        });
        Ok(Charge::Refused {
            retry_after: Duration::from_micros(u64::try_from(over.max(1)).unwrap_or(u64::MAX)),
        })
    }
}

enum Charge {
    /// Charged at the database's time `at`.
    Spent {
        at: NaiveDateTime,
    },
    Refused {
        retry_after: Duration,
    },
}

/// The most keys one [`hold`] names. The statement costs about 17 µs a key
/// (`DATABASE.md`, "Shared rate limit buckets"), so more keys than this
/// would spend a visible part of [`STORE_DEADLINE`].
pub const MAX_HOLD_KEYS: usize = 1000;

/// One key of a [`hold`]: one action per `window` for `key` of `scope`.
#[derive(Clone, Copy, Debug)]
pub struct Window<'a> {
    pub scope: &'a str,
    pub key: &'a str,
    pub window: Duration,
}

/// A key some earlier action still holds, and for how long.
#[derive(Debug, PartialEq, Eq)]
pub struct HeldKey {
    pub scope: String,
    pub key: String,
    pub remaining: Duration,
}

/// What [`hold`] decided.
#[derive(Debug)]
pub enum Hold {
    /// Every key is held for its window.
    Held(HoldReceipt),
    /// No key was taken. The keys an earlier action holds; empty when a
    /// concurrent hold of one of them won.
    Refused(Vec<HeldKey>),
    /// The shared tier did not decide: the store failed or missed its
    /// deadline, or the keys are more or longer than it holds. The caller's
    /// own limit stands.
    Local,
}

/// The keys of a successful [`hold`]. Dropping it keeps them held; a caller
/// may release them once when the action is known not to have happened.
#[must_use = "drop the receipt to keep the keys held, or release it once"]
#[derive(Debug)]
pub struct HoldReceipt {
    label: &'static str,
    deadline: Duration,
    scopes: Vec<String>,
    keys: Vec<String>,
    windows: Vec<i64>,
    at: NaiveDateTime,
}

impl HoldReceipt {
    /// Frees the keys this hold still holds: a key held again since stays.
    pub async fn release<'e>(self, store: impl PgExecutor<'e>) {
        let release = sqlx::query(
            "DELETE FROM ops.rate_limit_buckets b \
             USING unnest($1::text[], $2::text[], $3::bigint[]) AS w(scope, key, window_micros) \
             WHERE b.scope = w.scope AND b.key = w.key \
               AND b.full_at = $4::timestamp + w.window_micros * interval '1 microsecond'",
        )
        .bind(&self.scopes)
        .bind(&self.keys)
        .bind(&self.windows)
        .bind(self.at)
        .execute(store);
        match tokio::time::timeout(self.deadline, release).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                tracing::warn!(scope = self.label, %error, "shared rate limit release failed");
            }
            Err(_) => {
                tracing::warn!(
                    scope = self.label,
                    "shared rate limit release missed its deadline"
                );
            }
        }
    }

    /// [`Self::release`] in a task, so the caller neither waits for the
    /// store nor loses the release when its own future is dropped.
    pub fn release_in_background(self, pool: &PgPool) {
        let pool = pool.clone();
        crate::task::spawn(async move { self.release(&pool).await });
    }
}

/// Holds every key of `windows` for its window, or none of them: one action
/// per key per window across the fleet, for an action that names several
/// keys. One statement decides. A key is free when its row is absent or
/// full again, the same row a [`FleetLimiter`] of capacity one keeps.
///
/// The caller applies its own limit first and gives the keys in the case
/// the store should compare. `label` names the limit in the metrics and
/// logs; the store waits at most `deadline`.
pub async fn hold(
    pool: &PgPool,
    label: &'static str,
    windows: &[Window<'_>],
    deadline: Duration,
) -> Hold {
    let wanted: std::collections::BTreeMap<(&str, &str), i64> = windows
        .iter()
        .map(|w| {
            let micros = i64::try_from(w.window.as_micros()).unwrap_or(i64::MAX);
            ((w.scope, w.key), micros.max(1))
        })
        .collect();
    let nameable = wanted.keys().all(|(scope, key)| {
        !scope.is_empty() && scope.len() <= MAX_SCOPE_BYTES && key.len() <= MAX_KEY_BYTES
    });
    if wanted.is_empty() || wanted.len() > MAX_HOLD_KEYS || !nameable {
        return Hold::Local;
    }
    let receipt = HoldReceipt {
        label,
        deadline,
        scopes: wanted
            .keys()
            .map(|(scope, _)| (*scope).to_string())
            .collect(),
        keys: wanted.keys().map(|(_, key)| (*key).to_string()).collect(),
        windows: wanted.values().copied().collect(),
        at: NaiveDateTime::default(),
    };
    type Row = (
        NaiveDateTime,
        i64,
        Vec<String>,
        Vec<String>,
        Vec<NaiveDateTime>,
    );
    // The rows go in in key order, so two holds that share keys wait for
    // each other in one direction. A key that a concurrent hold took after
    // this statement's snapshot is skipped by the conflict clause, which the
    // count of written rows shows.
    let spend = sqlx::query_as::<_, Row>(
        "WITH clock AS (SELECT timezone('UTC', clock_timestamp()) AS at), \
         want AS ( \
           SELECT * FROM unnest($1::text[], $2::text[], $3::bigint[]) \
             AS w(scope, key, window_micros) \
         ), held AS ( \
           SELECT b.scope, b.key, b.full_at FROM ops.rate_limit_buckets b \
           JOIN want w ON w.scope = b.scope AND w.key = b.key \
           WHERE b.full_at > (SELECT at FROM clock) \
         ), spent AS ( \
           INSERT INTO ops.rate_limit_buckets AS b (scope, key, full_at) \
           SELECT w.scope, w.key, clock.at + w.window_micros * interval '1 microsecond' \
           FROM want w, clock \
           WHERE NOT EXISTS (SELECT 1 FROM held) \
           ORDER BY w.scope, w.key \
           ON CONFLICT (scope, key) DO UPDATE SET full_at = EXCLUDED.full_at \
             WHERE b.full_at <= (SELECT at FROM clock) \
           RETURNING b.key \
         ) \
         SELECT (SELECT at FROM clock), (SELECT count(*) FROM spent), \
                ARRAY(SELECT scope FROM held ORDER BY scope, key), \
                ARRAY(SELECT key FROM held ORDER BY scope, key), \
                ARRAY(SELECT full_at FROM held ORDER BY scope, key)",
    )
    .bind(&receipt.scopes)
    .bind(&receipt.keys)
    .bind(&receipt.windows)
    .fetch_one(pool);
    let (at, spent, held_scopes, held_keys, held_until) = match tokio::time::timeout(
        deadline, spend,
    )
    .await
    {
        Ok(Ok(row)) => row,
        Ok(Err(error)) => {
            tracing::warn!(scope = label, %error, "shared rate limit store failed; the process's own limit applies");
            STORE_UNAVAILABLE_COUNTER.handle([label]).increment(1);
            return Hold::Local;
        }
        Err(_) => {
            tracing::warn!(
                scope = label,
                "shared rate limit store missed its deadline; the process's own limit applies"
            );
            STORE_UNAVAILABLE_COUNTER.handle([label]).increment(1);
            return Hold::Local;
        }
    };
    let receipt = HoldReceipt { at, ..receipt };
    if usize::try_from(spent).ok() == Some(receipt.keys.len()) {
        return Hold::Held(receipt);
    }
    SHARED_DENIALS_COUNTER.handle([label]).increment(1);
    if held_keys.is_empty() {
        // A concurrent hold won one of the keys; the rest were written.
        receipt.release(pool).await;
        return Hold::Refused(Vec::new());
    }
    let held = held_scopes
        .into_iter()
        .zip(held_keys)
        .zip(held_until)
        .map(|((scope, key), until)| HeldKey {
            scope,
            key,
            remaining: (until - at).to_std().unwrap_or_default(),
        })
        .collect();
    Hold::Refused(held)
}

/// Deletes up to a batch of buckets that are full again and answers how
/// many. A full bucket and no row are the same bucket.
pub async fn sweep(pool: &PgPool) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "DELETE FROM ops.rate_limit_buckets \
         WHERE (scope, key) IN ( \
             SELECT scope, key FROM ops.rate_limit_buckets \
             WHERE full_at <= timezone('UTC', clock_timestamp()) \
             ORDER BY full_at LIMIT $1 FOR UPDATE SKIP LOCKED) \
           AND full_at <= timezone('UTC', clock_timestamp())",
    )
    .bind(SWEEP_BATCH)
    .execute(pool)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    async fn pool() -> Option<PgPool> {
        catalyst_db::scratch::pool(8).await
    }

    /// A key no other test of the shared scratch database uses.
    fn key() -> String {
        format!("0x{}", uuid::Uuid::new_v4().simple())
    }

    /// These tests assert what the shared tier decides, so a spend or refund
    /// waits for the store as long as a loaded runner needs. Under the
    /// production deadline a slow answer leaves the local one standing, which
    /// `an_unreachable_store_leaves_the_local_budget_in_force` covers.
    fn unhurried(scope: &'static str, capacity: u32, per: Duration) -> FleetLimiter {
        FleetLimiter::new(scope, capacity, per).with_store_deadline(Duration::from_secs(30))
    }

    fn at(base: NaiveDateTime, seconds: i64) -> Option<NaiveDateTime> {
        Some(base + chrono::Duration::seconds(seconds))
    }

    /// An hour ahead, at the microsecond precision PostgreSQL stores: the
    /// tests compare the stored `full_at` with times derived from it.
    fn base() -> NaiveDateTime {
        use chrono::Timelike;
        let at = (chrono::Utc::now() + chrono::Duration::hours(1)).naive_utc();
        at.with_nanosecond(at.nanosecond() / 1_000 * 1_000)
            .expect("a truncated nanosecond is in range")
    }

    async fn full_at(pool: &PgPool, scope: &str, key: &str) -> Option<NaiveDateTime> {
        sqlx::query_scalar("SELECT full_at FROM ops.rate_limit_buckets WHERE scope=$1 AND key=$2")
            .bind(scope)
            .bind(key)
            .fetch_optional(pool)
            .await
            .unwrap()
    }

    /// Two processes spending in turn get one budget between them, and the
    /// bucket refills continuously, as the in-process one does.
    #[tokio::test]
    async fn two_processes_share_one_bucket_that_refills_continuously() {
        let Some(pool) = pool().await else { return };
        let first = unhurried("test-shared", 10, Duration::from_secs(60));
        let second = unhurried("test-shared", 10, Duration::from_secs(60));
        let (key, now) = (key(), base());
        for i in 0..10 {
            let limiter = if i % 2 == 0 { &first } else { &second };
            let spend = limiter.reserve_at(&pool, &key, 1, at(now, 0)).await;
            drop(spend.expect("within the fleet budget"));
        }
        // Each process spent five of its own ten, so only the shared tier refuses.
        assert_eq!(
            first
                .reserve_at(&pool, &key, 1, at(now, 0))
                .await
                .unwrap_err(),
            RateLimitDenial::RetryAfter(Duration::from_secs(6))
        );
        assert_eq!(
            second
                .reserve_at(&pool, &key, 1, at(now, 3))
                .await
                .unwrap_err(),
            RateLimitDenial::RetryAfter(Duration::from_secs(3))
        );
        assert_eq!(
            full_at(&pool, "test-shared", &key).await,
            at(now, 60),
            "a refused spend leaves the row as it was"
        );
        drop(second.reserve_at(&pool, &key, 1, at(now, 6)).await.unwrap());
        assert_eq!(full_at(&pool, "test-shared", &key).await, at(now, 66));
    }

    #[tokio::test]
    async fn concurrent_processes_admit_exactly_the_budget() {
        let Some(pool) = pool().await else { return };
        let limiters = [
            Arc::new(unhurried("test-concurrent", 10, Duration::from_secs(3600))),
            Arc::new(unhurried("test-concurrent", 10, Duration::from_secs(3600))),
            Arc::new(unhurried("test-concurrent", 10, Duration::from_secs(3600))),
        ];
        let key = key();
        let mut attempts = tokio::task::JoinSet::new();
        for i in 0..30 {
            let (limiter, pool, key) = (limiters[i % 3].clone(), pool.clone(), key.clone());
            attempts.spawn(async move { limiter.allow(&pool, &key).await });
        }
        let mut allowed = 0;
        while let Some(result) = attempts.join_next().await {
            allowed += usize::from(result.unwrap());
        }
        assert_eq!(allowed, 10, "three processes of ten each admit ten");
    }

    #[tokio::test]
    async fn scopes_and_keys_do_not_share_a_bucket_and_keys_fold_case() {
        let Some(pool) = pool().await else { return };
        let one = unhurried("test-scope-one", 1, Duration::from_secs(3600));
        let other = unhurried("test-scope-other", 1, Duration::from_secs(3600));
        let peer = unhurried("test-scope-one", 1, Duration::from_secs(3600));
        let key = key();
        assert!(one.allow(&pool, &key).await);
        assert!(other.allow(&pool, &key).await, "another scope");
        assert!(one.allow(&pool, &self::key()).await, "another key");
        assert!(
            !peer.allow(&pool, &key.to_ascii_uppercase()).await,
            "the same key in another case, on another process"
        );
    }

    #[tokio::test]
    async fn a_weighted_spend_and_its_refund_reach_the_other_process() {
        let Some(pool) = pool().await else { return };
        let first = unhurried("test-refund", 10, Duration::from_secs(3600));
        let second = unhurried("test-refund", 10, Duration::from_secs(3600));
        let key = key();
        let spend = first.reserve(&pool, &key, 6).await.unwrap();
        assert!(second.reserve(&pool, &key, 6).await.is_err());
        assert_eq!(
            second.reserve(&pool, &key, 11).await.unwrap_err(),
            RateLimitDenial::CostExceedsCapacity
        );
        spend.refund(&pool).await;
        // `second` keeps the local charge of the spend the fleet refused.
        let third = unhurried("test-refund", 10, Duration::from_secs(3600));
        drop(
            third
                .reserve(&pool, &key, 6)
                .await
                .expect("the refund freed six"),
        );
        assert!(first.reserve(&pool, &key, 6).await.is_err());
        drop(third.reserve(&pool, &key, 4).await.unwrap());
    }

    /// A refund gives back only what has not refilled, so it cannot erase
    /// a later spend.
    #[tokio::test]
    async fn a_late_refund_gives_back_only_the_unpaid_part() {
        let Some(pool) = pool().await else { return };
        let limiter = unhurried("test-late-refund", 2, Duration::from_millis(400));
        let key = key();
        let old = limiter.reserve(&pool, &key, 1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(limiter.reserve(&pool, &key, 1).await.unwrap());
        let before = full_at(&pool, "test-late-refund", &key).await.unwrap();
        old.refund(&pool).await;
        let after = full_at(&pool, "test-late-refund", &key).await.unwrap();
        assert_eq!(
            before, after,
            "the old spend had refilled before the refund"
        );
    }

    #[tokio::test]
    async fn an_unreachable_store_leaves_the_local_budget_in_force() {
        let closed = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(50))
            .connect_lazy("postgres://127.0.0.1:1/none")
            .unwrap();
        let limiter = FleetLimiter::new("test-store-down", 2, Duration::from_secs(3600));
        let spend = limiter.reserve(&closed, "0xabc", 1).await.unwrap();
        assert!(limiter.allow(&closed, "0xABC").await);
        assert!(
            !limiter.allow(&closed, "0xabc").await,
            "the process's own budget still refuses"
        );
        spend.refund(&closed).await;
        assert!(
            limiter.allow(&closed, "0xabc").await,
            "the local refund applies"
        );
    }

    /// A spend and its refund on one held connection reach the shared row
    /// with no second connection: the pool here has only that one. A spend
    /// abandoned at its deadline leaves the connection usable.
    #[tokio::test]
    async fn a_held_connection_carries_the_spend_and_the_refund() {
        let Some(pool) = catalyst_db::scratch::pool(1).await else {
            return;
        };
        let limiter = unhurried("test-held", 2, Duration::from_secs(3600));
        let peer = unhurried("test-held", 2, Duration::from_secs(3600));
        let key = key();
        let mut conn = pool.acquire().await.unwrap();
        let spend = limiter.reserve_on(&mut conn, &key, 2).await.unwrap();
        assert!(peer.reserve_on(&mut conn, &key, 1).await.is_err());
        spend.refund_on(&mut conn).await;
        let peer = unhurried("test-held", 2, Duration::from_secs(3600));
        drop(peer.reserve_on(&mut conn, &key, 2).await.unwrap());

        let slow = tokio::time::timeout(
            Duration::from_millis(10),
            sqlx::query("SELECT pg_sleep(0.05)").execute(&mut *conn),
        );
        assert!(slow.await.is_err(), "the statement was abandoned");
        assert!(
            limiter.reserve_on(&mut conn, &key, 1).await.is_err(),
            "the connection answers the next spend"
        );
    }

    #[tokio::test]
    async fn a_background_refund_reaches_the_shared_row() {
        let Some(pool) = pool().await else { return };
        let limiter = unhurried("test-background", 2, Duration::from_secs(3600));
        let key = key();
        let spend = limiter.reserve(&pool, &key, 2).await.unwrap();
        let charged = full_at(&pool, "test-background", &key).await.unwrap();
        spend.refund_in_background(&pool);
        assert!(
            !limiter.is_rate_limited(&key),
            "the local refund is immediate"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            while full_at(&pool, "test-background", &key).await.unwrap() >= charged {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the shared refund landed");
    }

    #[tokio::test]
    async fn a_key_the_store_cannot_name_is_bounded_locally() {
        let Some(pool) = pool().await else { return };
        let limiter = unhurried("test-long-key", 1, Duration::from_secs(3600));
        let key = "k".repeat(MAX_KEY_BYTES + 1);
        assert!(limiter.allow(&pool, &key).await);
        assert!(!limiter.allow(&pool, &key).await);
        assert_eq!(full_at(&pool, "test-long-key", &key).await, None);
    }

    fn windows<'a>(scope: &'a str, keys: &'a [String], window: Duration) -> Vec<Window<'a>> {
        keys.iter()
            .map(|key| Window { scope, key, window })
            .collect()
    }

    const UNHURRIED: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn a_hold_takes_every_key_or_none() {
        let Some(pool) = pool().await else { return };
        let (a, b, c) = (key(), key(), key());
        let minute = Duration::from_secs(60);

        let first = [a.clone(), b.clone(), a.clone()];
        let Hold::Held(receipt) = hold(
            &pool,
            "test.hold",
            &windows("test.hold", &first, minute),
            UNHURRIED,
        )
        .await
        else {
            panic!("free keys are held");
        };
        assert!(full_at(&pool, "test.hold", &a).await.is_some());

        // One held key refuses the whole set and leaves the free key free.
        let second = [b.clone(), c.clone()];
        let Hold::Refused(held) = hold(
            &pool,
            "test.hold",
            &windows("test.hold", &second, minute),
            UNHURRIED,
        )
        .await
        else {
            panic!("a held key refuses");
        };
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].scope.as_str(), &held[0].key), ("test.hold", &b));
        assert!(held[0].remaining > Duration::from_secs(50) && held[0].remaining <= minute);
        assert_eq!(full_at(&pool, "test.hold", &c).await, None);

        // Another scope's keys are its own.
        let other = hold(
            &pool,
            "test.hold",
            &windows("test.hold.other", &second, minute),
            UNHURRIED,
        )
        .await;
        assert!(matches!(other, Hold::Held(_)), "{other:?}");

        receipt.release(&pool).await;
        assert_eq!(full_at(&pool, "test.hold", &a).await, None);
        let again = hold(
            &pool,
            "test.hold",
            &windows("test.hold", &second, minute),
            UNHURRIED,
        )
        .await;
        assert!(matches!(again, Hold::Held(_)), "{again:?}");
    }

    #[tokio::test]
    async fn a_hold_ends_with_its_window_and_a_release_spares_a_later_hold() {
        let Some(pool) = pool().await else { return };
        let keys = [key()];
        let short = Duration::from_millis(300);
        let Hold::Held(stale) = hold(
            &pool,
            "test.hold",
            &windows("test.hold", &keys, short),
            UNHURRIED,
        )
        .await
        else {
            panic!("a free key is held");
        };
        tokio::time::sleep(short + Duration::from_millis(50)).await;
        let later = hold(
            &pool,
            "test.hold",
            &windows("test.hold", &keys, Duration::from_secs(60)),
            UNHURRIED,
        )
        .await;
        assert!(matches!(later, Hold::Held(_)), "{later:?}");
        stale.release(&pool).await;
        assert!(
            full_at(&pool, "test.hold", &keys[0]).await.is_some(),
            "the first hold's release leaves the key the second holds"
        );
    }

    #[tokio::test]
    async fn concurrent_holds_of_overlapping_keys_admit_one() {
        let Some(pool) = pool().await else { return };
        let shared_key = key();
        let minute = Duration::from_secs(60);
        let attempts = (0..8).map(|_| {
            let pool = pool.clone();
            let keys = [key(), shared_key.clone(), key()];
            async move {
                let outcome = hold(
                    &pool,
                    "test.hold",
                    &windows("test.hold", &keys, minute),
                    UNHURRIED,
                )
                .await;
                (keys, matches!(outcome, Hold::Held(_)))
            }
        });
        let outcomes = futures::future::join_all(attempts).await;
        assert_eq!(outcomes.iter().filter(|(_, held)| *held).count(), 1);
        for (keys, held) in outcomes {
            for own in [&keys[0], &keys[2]] {
                assert_eq!(
                    full_at(&pool, "test.hold", own).await.is_some(),
                    held,
                    "a refused hold keeps none of its own keys"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_hold_the_store_cannot_take_is_left_to_the_caller() {
        let Some(pool) = pool().await else { return };
        let minute = Duration::from_secs(60);
        let many: Vec<String> = (0..=MAX_HOLD_KEYS).map(|_| key()).collect();
        let long = ["k".repeat(MAX_KEY_BYTES + 1)];
        for keys in [&many[..], &long[..], &[]] {
            let outcome = hold(
                &pool,
                "test.hold",
                &windows("test.hold", keys, minute),
                UNHURRIED,
            )
            .await;
            assert!(matches!(outcome, Hold::Local), "{outcome:?}");
        }
        assert_eq!(full_at(&pool, "test.hold", &many[0]).await, None);

        let closed = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .unwrap();
        let outcome = hold(
            &closed,
            "test.hold",
            &windows("test.hold", &many[..1], minute),
            Duration::from_millis(250),
        )
        .await;
        assert!(matches!(outcome, Hold::Local), "{outcome:?}");
    }

    #[tokio::test]
    async fn the_sweep_deletes_only_full_buckets() {
        // The sweep deletes every full bucket in the database, whatever its
        // scope. On the database the other tests share it could delete a row
        // another test still reads, such as the one a background refund has
        // just refilled, so this test runs on a database of its own.
        let Some(pool) = catalyst_db::scratch::isolated_pool(2).await else {
            return;
        };
        let brief = unhurried("test-sweep", 1, Duration::from_millis(1));
        let long = unhurried("test-sweep", 1, Duration::from_secs(3600));
        let (gone, kept) = (key(), key());
        assert!(brief.allow(&pool, &gone).await);
        assert!(long.allow(&pool, &kept).await);
        tokio::time::sleep(Duration::from_millis(20)).await;
        while sweep(&pool).await.unwrap() == u64::try_from(SWEEP_BATCH).unwrap() {}
        assert_eq!(full_at(&pool, "test-sweep", &gone).await, None);
        assert!(full_at(&pool, "test-sweep", &kept).await.is_some());
    }
}
