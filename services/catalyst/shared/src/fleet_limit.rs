//! [`FleetLimiter`]: a per-key token bucket every process of a node shares.
//!
//! Two tiers. The process's own [`RateLimiter`] answers first, at the full
//! budget, so a flood past one process's budget is refused in memory and
//! never reaches the database. A spend it admits is then charged to the
//! key's row of `ops.rate_limit_buckets`, which holds the same bucket for
//! every process: `full_at`, the time the bucket is back to full. One
//! conditional upsert charges it, and a refused spend writes nothing.
//!
//! The shared tier never makes a request fail that the process's own tier
//! admits for any reason but the budget: a store that errors or does not
//! answer within [`STORE_DEADLINE`] leaves the local answer standing and
//! counts [`STORE_UNAVAILABLE`]. A key the shared tier refuses keeps its
//! local charge, so repeated attempts are refused in memory.

use std::time::Duration;

use chrono::NaiveDateTime;
use sqlx::PgPool;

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
        self.local.refund();
        let Some(charge) = self.shared else {
            return;
        };
        let scope = self.limiter.scope;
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
        .execute(pool);
        match tokio::time::timeout(STORE_DEADLINE, refund).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(scope, %error, "shared rate limit refund failed"),
            Err(_) => tracing::warn!(scope, "shared rate limit refund missed its deadline"),
        }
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
        }
    }

    /// Sets the local tier's key cap before the limiter is used.
    pub fn with_max_buckets(mut self, max_buckets: usize) -> Self {
        self.local = self.local.with_max_buckets(max_buckets);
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

    /// Whether one token of `key` was spent.
    pub async fn allow(&self, pool: &PgPool, key: &str) -> bool {
        self.reserve(pool, key, 1).await.is_ok()
    }

    async fn reserve_at(
        &self,
        pool: &PgPool,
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
        let charge =
            tokio::time::timeout(STORE_DEADLINE, self.charge(pool, &key, cost_micros, now)).await;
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
    async fn charge(
        &self,
        pool: &PgPool,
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
            .fetch_one(pool)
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
        let first = FleetLimiter::new("test-shared", 10, Duration::from_secs(60));
        let second = FleetLimiter::new("test-shared", 10, Duration::from_secs(60));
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
            "a refused spend writes nothing"
        );
        drop(second.reserve_at(&pool, &key, 1, at(now, 6)).await.unwrap());
        assert_eq!(full_at(&pool, "test-shared", &key).await, at(now, 66));
    }

    #[tokio::test]
    async fn concurrent_processes_admit_exactly_the_budget() {
        let Some(pool) = pool().await else { return };
        let limiters = [
            Arc::new(FleetLimiter::new(
                "test-concurrent",
                10,
                Duration::from_secs(3600),
            )),
            Arc::new(FleetLimiter::new(
                "test-concurrent",
                10,
                Duration::from_secs(3600),
            )),
            Arc::new(FleetLimiter::new(
                "test-concurrent",
                10,
                Duration::from_secs(3600),
            )),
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
        let one = FleetLimiter::new("test-scope-one", 1, Duration::from_secs(3600));
        let other = FleetLimiter::new("test-scope-other", 1, Duration::from_secs(3600));
        let peer = FleetLimiter::new("test-scope-one", 1, Duration::from_secs(3600));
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
        let first = FleetLimiter::new("test-refund", 10, Duration::from_secs(3600));
        let second = FleetLimiter::new("test-refund", 10, Duration::from_secs(3600));
        let key = key();
        let spend = first.reserve(&pool, &key, 6).await.unwrap();
        assert!(second.reserve(&pool, &key, 6).await.is_err());
        assert_eq!(
            second.reserve(&pool, &key, 11).await.unwrap_err(),
            RateLimitDenial::CostExceedsCapacity
        );
        spend.refund(&pool).await;
        // `second` keeps the local charge of the spend the fleet refused.
        let third = FleetLimiter::new("test-refund", 10, Duration::from_secs(3600));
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
        let limiter = FleetLimiter::new("test-late-refund", 2, Duration::from_millis(400));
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

    #[tokio::test]
    async fn a_key_the_store_cannot_name_is_bounded_locally() {
        let Some(pool) = pool().await else { return };
        let limiter = FleetLimiter::new("test-long-key", 1, Duration::from_secs(3600));
        let key = "k".repeat(MAX_KEY_BYTES + 1);
        assert!(limiter.allow(&pool, &key).await);
        assert!(!limiter.allow(&pool, &key).await);
        assert_eq!(full_at(&pool, "test-long-key", &key).await, None);
    }

    #[tokio::test]
    async fn the_sweep_deletes_only_full_buckets() {
        let Some(pool) = pool().await else { return };
        let brief = FleetLimiter::new("test-sweep", 1, Duration::from_millis(1));
        let long = FleetLimiter::new("test-sweep", 1, Duration::from_secs(3600));
        let (gone, kept) = (key(), key());
        assert!(brief.allow(&pool, &gone).await);
        assert!(long.allow(&pool, &kept).await);
        tokio::time::sleep(Duration::from_millis(20)).await;
        while sweep(&pool).await.unwrap() == u64::try_from(SWEEP_BATCH).unwrap() {}
        assert_eq!(full_at(&pool, "test-sweep", &gone).await, None);
        assert!(full_at(&pool, "test-sweep", &kept).await.is_some());
    }
}
