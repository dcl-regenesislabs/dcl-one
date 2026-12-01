//! Asset-bundle conversion hand-off: every scene this node published itself
//! (a Genesis scene with a `content.local_entities` row, and a world scene
//! with no `mirror_source`) is handed to the external abgen function named by
//! `ABGEN_LAMBDA_FUNCTION`, by an asynchronous Lambda invocation ([`lambda`]).
//! Entities synced from other catalysts and mirrored worlds are never queued.
//! Off while the setting is empty.
//!
//! The queue is `ops.abgen_conversion`, one row per entity. Filling it is a
//! reconcile over the content and worlds tables ([`reconcile`]), not a hook
//! of the publish path: a pass runs every [`RECONCILE_EVERY`] and soon after
//! a notification on `new_deployment` or `world_authority`, which only
//! requests a reconcile; sending and counting run on a five-second tick. The
//! every-minute reconcile also sweeps the terminal rows of entities that are no
//! longer active ([`sweep`]). One leased job (`abgen-conversion`, so one `serve` process)
//! reconciles, listens and sends. It claims a due row, sends the function
//! `{"entityId", "contentServerUrl"}` and records the answer: 202 `sent`;
//! 429, 5xx, a timeout or a transport error retry with a doubling delay until
//! [`MAX_ATTEMPTS`] (then `failed`); 401, 403, 404 and a failure to obtain
//! credentials are the configuration's, not the entity's: the row stays
//! `queued`, its attempt uncounted, and all sending pauses with a delay that
//! doubles to five minutes until a send succeeds; any other answer `failed`,
//! with the status and the error type kept. One send is in flight at a time,
//! at most one a second, and an unreachable function ends a pass at its first
//! failure. A send is bounded at about 20 s, and its pacing wait is skipped on
//! shutdown, so it normally finishes before the process stops. Delivery is at
//! least once: a process stopped mid-send, or a `finish` that fails after a
//! 202, sends the entity again when its claim expires, and a row whose last
//! allowed attempt that was ends `failed`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::NaiveDateTime;
use dcl_metrics::{CounterFamily, Descriptor, GaugeFamily, Unit};
use parking_lot::Mutex;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::jobs::{JobContext, Jobs};
use crate::shared::casts::ApproxF64;

mod lambda;
#[cfg(test)]
mod tests;

use lambda::Outcome;

const JOB: &str = "abgen-conversion";
/// The send loop's pace: due retries are found within this.
const TICK: Duration = Duration::from_secs(5);
/// The catch-up reconcile, whatever the notifications said.
const RECONCILE_EVERY: Duration = Duration::from_secs(60);
/// A notification starts a reconcile no sooner than this after the last, so a
/// burst of synced deployments is one pass.
const MIN_GAP: Duration = Duration::from_secs(2);
/// Entities one reconcile queues at most for each source; a larger backlog
/// is queued over the following passes.
const RECONCILE_LIMIT: i64 = 100;
/// Rows one loop iteration sends at most before it reconciles and records again.
const PASS_LIMIT: usize = 10;
/// The least time between two sends.
const SEND_GAP: Duration = Duration::from_secs(1);
/// The first pause after a configuration refusal, doubling to [`MAX_RETRY_DELAY`].
const PAUSE_BASE: Duration = Duration::from_secs(10);
/// Terminal rows one catch-up reconcile deletes at most.
const SWEEP_LIMIT: i64 = 100;
/// A claimed row is due again after this: a send is bounded far below it.
const SEND_LEASE: Duration = Duration::from_secs(300);
const MAX_ATTEMPTS: i32 = 12;
const RETRY_BASE: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);
/// The function's answer kept in `last_error`, at most.
const ERROR_TEXT_CAP: usize = 8 * 1024;
/// An idle listener is asked a statement this often, so a session that ended
/// without an error is noticed.
const LISTENER_IDLE: Duration = Duration::from_secs(60);
const CHANNELS: [&str; 2] = ["new_deployment", "world_authority"];

const SENDS: CounterFamily<1> = CounterFamily::new(
    "abgen_conversion_sends_total",
    "Asset-bundle function invocations by outcome: sent, retried, blocked or failed.",
    None,
    &["outcome"],
);
const OPEN: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_open_rows",
    "Entities queued or being sent to the asset-bundle function; reported by the process holding the job.",
    None,
    &[],
);
const OLDEST_OPEN_AGE: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_oldest_open_age_seconds",
    "Age of the oldest queued or in-flight entity; reported by the process holding the job.",
    Some(Unit::Seconds),
    &[],
);

const FAILED: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_failed_rows",
    "Entities the asset-bundle function refused individually or that spent their attempts; reported by the process holding the job.",
    None,
    &[],
);

pub const FAMILIES: &[Descriptor] = &[
    SENDS.descriptor,
    OPEN.descriptor,
    OLDEST_OPEN_AGE.descriptor,
    FAILED.descriptor,
];

/// Locally published Genesis scenes that are active: not overwritten (no
/// `deleter_deployment`) and not unpublished (not tombstoned). `local_entities`
/// is the provenance of this node's own scene deploys; a synced entity has no row.
const QUEUE_CONTENT: &str = "\
INSERT INTO ops.abgen_conversion (entity_id, kind) \
SELECT d.entity_id, 'content' \
FROM content.local_entities le \
JOIN content.deployments d ON d.entity_id = le.entity_id \
WHERE le.tombstoned_at IS NULL \
  AND d.deleter_deployment IS NULL \
  AND d.entity_type = 'scene' \
  AND NOT EXISTS (SELECT 1 FROM ops.abgen_conversion q WHERE q.entity_id = d.entity_id) \
ORDER BY le.published_at DESC, d.entity_id \
LIMIT $1 \
ON CONFLICT (entity_id) DO NOTHING";

/// World scenes this node hosts as its own publish: a replaced or undeployed
/// scene has no row, and a mirrored one has a `mirror_source`.
const QUEUE_WORLDS: &str = "\
INSERT INTO ops.abgen_conversion (entity_id, kind) \
SELECT s.entity_id, 'world' \
FROM worlds.world_scenes s \
WHERE s.mirror_source IS NULL \
  AND NOT EXISTS (SELECT 1 FROM ops.abgen_conversion q WHERE q.entity_id = s.entity_id) \
ORDER BY s.created_at DESC, s.entity_id \
LIMIT $1 \
ON CONFLICT (entity_id) DO NOTHING";

/// The terminal rows of entities that are no longer active: the negation of
/// [`QUEUE_CONTENT`] and [`QUEUE_WORLDS`].
const SWEEP: &str = "\
DELETE FROM ops.abgen_conversion \
WHERE entity_id IN ( \
  SELECT c.entity_id FROM ops.abgen_conversion c \
  WHERE c.status IN ('sent', 'failed') \
    AND ((c.kind = 'content' AND NOT EXISTS ( \
            SELECT 1 FROM content.local_entities le \
            JOIN content.deployments d ON d.entity_id = le.entity_id \
            WHERE le.entity_id = c.entity_id \
              AND le.tombstoned_at IS NULL \
              AND d.deleter_deployment IS NULL \
              AND d.entity_type = 'scene')) \
      OR (c.kind = 'world' AND NOT EXISTS ( \
            SELECT 1 FROM worlds.world_scenes s \
            WHERE s.entity_id = c.entity_id AND s.mirror_source IS NULL))) \
  ORDER BY c.updated_at, c.entity_id \
  LIMIT $1)";

/// The entities one reconcile queued.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Reconciled {
    pub content: u64,
    pub worlds: u64,
}

impl Reconciled {
    /// A source filled its bound: more may wait for the next pass.
    fn more_waiting(&self) -> bool {
        let limit = u64::try_from(RECONCILE_LIMIT).unwrap_or(u64::MAX);
        self.content >= limit || self.worlds >= limit
    }
}

/// Queues, for each source, up to `limit` active local entities that have no
/// row yet. Inserts nothing for an entity already queued, sent or failed.
pub(crate) async fn reconcile(pool: &PgPool, limit: i64) -> sqlx::Result<Reconciled> {
    let content = sqlx::query(QUEUE_CONTENT)
        .bind(limit)
        .execute(pool)
        .await?
        .rows_affected();
    let worlds = sqlx::query(QUEUE_WORLDS)
        .bind(limit)
        .execute(pool)
        .await?
        .rows_affected();
    Ok(Reconciled { content, worlds })
}

/// Deletes up to `limit` `sent` or `failed` rows whose entity no longer
/// passes the queueing filters of [`reconcile`], the oldest first; a `queued`
/// or `sending` row is never deleted. Answers the rows deleted.
pub(crate) async fn sweep(pool: &PgPool, limit: i64) -> sqlx::Result<u64> {
    Ok(sqlx::query(SWEEP)
        .bind(limit)
        .execute(pool)
        .await?
        .rows_affected())
}

/// Starts the conversion job when `ABGEN_LAMBDA_FUNCTION` is set. The ARN, the
/// credentials and `PUBLIC_URL` are checked here, so a node that cannot run
/// the hand-off does not start.
pub fn start(config: &Config, pool: &PgPool, jobs: &Jobs) -> anyhow::Result<()> {
    let Some(raw) = Config::non_empty(&config.admin.abgen_lambda_function) else {
        return Ok(());
    };
    let function = lambda::FunctionArn::parse(&raw).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        Config::non_empty(&config.node.public_url).is_some(),
        "ABGEN_LAMBDA_FUNCTION is set but PUBLIC_URL is not: the function reads each entity \
         from this node's public address"
    );
    let credentials = lambda::CredentialSource::from_env(&|key| std::env::var(key).ok())?;
    let invoker = lambda::Invoker::new(function, credentials)
        .context("building the asset-bundle function client")?;
    let own = config.node.own_url();
    let worker = Arc::new(Worker {
        pool: pool.clone(),
        invoker,
        content_url: format!("{own}/content"),
        worlds_url: format!("{own}/worlds-content-server"),
        wake: Notify::new(),
        send_gap: SEND_GAP,
        pause: Mutex::new(Pause::default()),
    });
    worker.spawn(jobs);
    tracing::info!("handing locally published entities to the asset-bundle function");
    Ok(())
}

struct Worker {
    pool: PgPool,
    invoker: lambda::Invoker,
    /// The content address the function receives for a Genesis entity.
    content_url: String,
    /// The content address the function receives for a world scene.
    worlds_url: String,
    /// Set by the listener: a deployment or a world change committed.
    wake: Notify,
    /// The least time between two sends.
    send_gap: Duration,
    pause: Mutex<Pause>,
}

/// What the send loop remembers between passes.
#[derive(Default)]
struct Pause {
    /// No send before this, after a configuration refusal.
    until: Option<Instant>,
    /// The last pause's length; zero after a send succeeded.
    delay: Duration,
    last_send: Option<Instant>,
}

struct Claimed {
    entity_id: String,
    kind: String,
    attempts: i32,
}

impl Worker {
    fn spawn(self: Arc<Self>, jobs: &Jobs) {
        jobs.spawn_leased(JOB, move |ctx| {
            let this = self.clone();
            async move { this.run(&ctx).await }
        });
    }

    /// The job body: the listener beside the work loop. Both stop with the
    /// lease; the gauges, which only the holder reports, are left at zero.
    async fn run(&self, ctx: &JobContext) -> anyhow::Result<()> {
        let result = tokio::select! {
            _ = listen(&self.pool, &self.wake) => Ok(()),
            result = self.work(ctx) => result,
        };
        OPEN.handle([]).set(0.0);
        OLDEST_OPEN_AGE.handle([]).set(0.0);
        FAILED.handle([]).set(0.0);
        result
    }

    async fn work(&self, ctx: &JobContext) -> anyhow::Result<()> {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_reconcile: Option<Instant> = None;
        let mut woken = true;
        loop {
            let ticked = tokio::select! {
                _ = ctx.cancel.cancelled() => return Ok(()),
                _ = ticker.tick() => true,
                _ = self.wake.notified() => {
                    woken = true;
                    false
                }
            };
            let catch_up = last_reconcile.is_none_or(|at| at.elapsed() >= RECONCILE_EVERY);
            let due = catch_up
                || (woken && last_reconcile.is_none_or(|at| at.elapsed() >= MIN_GAP));
            if due {
                last_reconcile = Some(Instant::now());
                if catch_up {
                    match sweep(&self.pool, SWEEP_LIMIT).await {
                        Ok(0) => {}
                        Ok(swept) => ctx.progress(format!("swept {swept}")),
                        Err(e) => {
                            tracing::error!(job = JOB, error = %e, "sweep failed");
                            ctx.error(format!("sweep: {e}"));
                        }
                    }
                }
                match reconcile(&self.pool, RECONCILE_LIMIT).await {
                    Ok(queued) => {
                        woken = queued.more_waiting();
                        if queued != Reconciled::default() {
                            ctx.progress(format!("queued {queued:?}"));
                        }
                    }
                    Err(e) => {
                        tracing::error!(job = JOB, error = %e, "reconcile failed");
                        ctx.error(format!("reconcile: {e}"));
                    }
                }
            }
            if ticked {
                if let Err(e) = self.send_due(&ctx.cancel).await {
                    tracing::error!(job = JOB, error = %e, "sending failed");
                    ctx.error(format!("send: {e}"));
                }
                if let Err(e) = self.record_open().await {
                    tracing::warn!(job = JOB, error = %e, "the open rows were not counted");
                }
            }
        }
    }

    /// Claims and sends due rows one at a time, at most [`PASS_LIMIT`], until
    /// none is due, `cancel` fires between two rows, sending is paused, a
    /// send is blocked or a send must be retried. A send is bounded by the
    /// credentials and request timeouts, about 20 s, and the pacing wait is
    /// skipped once `cancel` fires.
    async fn send_due(&self, cancel: &CancellationToken) -> sqlx::Result<()> {
        if self.pause.lock().until.is_some_and(|until| until > Instant::now()) {
            return Ok(());
        }
        for _ in 0..PASS_LIMIT {
            self.wait_for_gap(cancel).await;
            if cancel.is_cancelled() {
                break;
            }
            let Some(row) = self.claim().await? else {
                break;
            };
            let outcome = if row.attempts > MAX_ATTEMPTS {
                // The last allowed send never recorded its outcome (its worker
                // died): the row ends here rather than being sent past the bound.
                Outcome::Failed("the attempts were spent and the last outcome was not recorded".into())
            } else {
                let outcome = self.send(&row).await;
                self.pause.lock().last_send = Some(Instant::now());
                outcome
            };
            if let Outcome::Blocked(reason) = &outcome {
                self.release(&row, reason).await?;
                self.pause_sending(reason);
                SENDS.handle(["blocked"]).increment(1);
                break;
            }
            let Some(state) = self.finish(&row, &outcome).await? else {
                tracing::warn!(job = JOB, entity_id = %row.entity_id, attempts = row.attempts, "discarded a stale outcome: the claim had been taken again");
                continue;
            };
            if state == "sent" {
                self.pause.lock().delay = Duration::ZERO;
            }
            let label = match state {
                "sent" => "sent",
                "queued" => "retried",
                _ => "failed",
            };
            SENDS.handle([label]).increment(1);
            tracing::info!(job = JOB, entity_id = %row.entity_id, kind = %row.kind, attempts = row.attempts, state, "asset-bundle function invoked");
            if matches!(outcome, Outcome::Retry(_)) {
                break;
            }
        }
        Ok(())
    }

    /// Waits out what is left of [`Worker::send_gap`] since the last send, or
    /// until `cancel` fires.
    async fn wait_for_gap(&self, cancel: &CancellationToken) {
        let last = self.pause.lock().last_send;
        if let Some(wait) = last.and_then(|at| self.send_gap.checked_sub(at.elapsed())) {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => {}
            }
        }
    }

    /// Pauses all sending, the delay doubling from [`PAUSE_BASE`] to
    /// [`MAX_RETRY_DELAY`]; logged once for each pause.
    fn pause_sending(&self, reason: &str) {
        let mut pause = self.pause.lock();
        pause.delay = if pause.delay.is_zero() {
            PAUSE_BASE
        } else {
            pause.delay.saturating_mul(2).min(MAX_RETRY_DELAY)
        };
        pause.until = Some(Instant::now() + pause.delay);
        tracing::warn!(job = JOB, reason, pause_secs = pause.delay.as_secs(), "sending to the asset-bundle function is paused: the configuration is refused");
    }

    async fn claim(&self) -> sqlx::Result<Option<Claimed>> {
        let now = now();
        let row: Option<(String, String, i32)> = sqlx::query_as(
            "UPDATE ops.abgen_conversion \
             SET status = 'sending', attempts = attempts + 1, next_attempt_at = $2, updated_at = $1 \
             WHERE entity_id = (SELECT entity_id FROM ops.abgen_conversion \
                                WHERE status IN ('queued', 'sending') AND next_attempt_at <= $1 \
                                ORDER BY next_attempt_at, entity_id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING entity_id, kind, attempts",
        )
        .bind(now)
        .bind(now + chrono::Duration::from_std(SEND_LEASE).unwrap_or_default())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(entity_id, kind, attempts)| Claimed {
            entity_id,
            kind,
            attempts,
        }))
    }

    async fn send(&self, row: &Claimed) -> Outcome {
        let address = if row.kind == "world" {
            &self.worlds_url
        } else {
            &self.content_url
        };
        self.invoker
            .invoke(lambda::payload(&row.entity_id, address))
            .await
    }

    /// Records the outcome; `attempts` fences a worker whose lease ran out and
    /// whose row another claim took. Answers the state written, or `None`
    /// when the fence refused the write.
    async fn finish(
        &self,
        row: &Claimed,
        outcome: &Outcome,
    ) -> sqlx::Result<Option<&'static str>> {
        let now = now();
        let (state, next, error): (&'static str, NaiveDateTime, Option<&str>) = match outcome {
            Outcome::Sent => ("sent", now, None),
            Outcome::Retry(error) if row.attempts >= MAX_ATTEMPTS => {
                ("failed", now, Some(error.as_str()))
            }
            Outcome::Retry(error) => (
                "queued",
                now + chrono::Duration::from_std(retry_delay(row.attempts)).unwrap_or_default(),
                Some(error.as_str()),
            ),
            Outcome::Failed(error) | Outcome::Blocked(error) => {
                ("failed", now, Some(error.as_str()))
            }
        };
        let written = sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = $3, next_attempt_at = $4, last_error = $5, updated_at = $6 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(state)
        .bind(next)
        .bind(error.map(capped))
        .bind(now)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((written > 0).then_some(state))
    }

    /// Gives a claim back unsent for a refused configuration: `queued`, due
    /// now, the attempt uncounted, `reason` kept. Fenced as [`Worker::finish`] is.
    async fn release(&self, row: &Claimed, reason: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = 'queued', attempts = attempts - 1, next_attempt_at = $3, \
                 last_error = $4, updated_at = $3 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(now())
        .bind(capped(reason))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Sets the gauges: the open rows, the age of the oldest, the failed rows.
    async fn record_open(&self) -> sqlx::Result<()> {
        let (open, oldest): (i64, Option<f64>) = sqlx::query_as(
            "SELECT count(*), EXTRACT(EPOCH FROM ($1::timestamp - min(created_at)))::float8 \
             FROM ops.abgen_conversion WHERE status IN ('queued', 'sending')",
        )
        .bind(now())
        .fetch_one(&self.pool)
        .await?;
        OPEN.handle([]).set(open.approx_f64());
        OLDEST_OPEN_AGE.handle([]).set(oldest.unwrap_or(0.0));
        let failed: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ops.abgen_conversion WHERE status = 'failed'")
                .fetch_one(&self.pool)
                .await?;
        FAILED.handle([]).set(failed.approx_f64());
        Ok(())
    }
}

/// Wakes `wake` at each subscription and at each notice on [`CHANNELS`] that
/// can mean a new local entity: a deployment of a scene
/// (`<entity type>:<entity id>`) or a world change (`world:<name>`).
/// PostgreSQL keeps nothing for a session that is away, so the periodic
/// reconcile is the source of truth. The subscription holds one connection of
/// `pool`; a session that ended is subscribed again.
async fn listen(pool: &PgPool, wake: &Notify) {
    loop {
        let ended: sqlx::Result<()> = async {
            let mut listener = PgListener::connect_with(pool).await?;
            listener.listen_all(CHANNELS).await?;
            wake.notify_one();
            loop {
                match tokio::time::timeout(LISTENER_IDLE, listener.try_recv()).await {
                    Ok(message) => {
                        let Some(message) = message? else {
                            return Ok(());
                        };
                        if wakes(message.payload()) {
                            wake.notify_one();
                        }
                    }
                    Err(_) => {
                        let ping = sqlx::query("SELECT 1").execute(&mut listener);
                        let ping = tokio::time::timeout(Duration::from_secs(10), ping);
                        ping.await.map_err(|_| sqlx::Error::PoolTimedOut)??;
                    }
                }
            }
        }
        .await;
        tracing::warn!(job = JOB, ?ended, "conversion listener disconnected; it subscribes again");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Whether a notice's payload can name a new local entity.
fn wakes(payload: &str) -> bool {
    matches!(
        payload.split_once(':'),
        Some(("scene" | "world", _))
    )
}

/// The wait after the `attempts`-th send failed: the base, doubling, capped.
fn retry_delay(attempts: i32) -> Duration {
    let doublings = attempts.saturating_sub(1).clamp(0, 16).unsigned_abs();
    RETRY_BASE
        .saturating_mul(1u32 << doublings)
        .min(MAX_RETRY_DELAY)
}

fn capped(text: &str) -> String {
    text[..text.floor_char_boundary(ERROR_TEXT_CAP)].to_string()
}

fn now() -> NaiveDateTime {
    chrono::Utc::now().naive_utc()
}
