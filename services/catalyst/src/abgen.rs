//! Asset-bundle conversion hand-off: every scene this node published itself
//! (a Genesis scene, wearable or emote with a `content.local_entities` row,
//! and a world scene with no `mirror_source`) is handed once to the external
//! abgen function named by `ABGEN_LAMBDA_FUNCTION`, by an asynchronous Lambda
//! invocation ([`lambda`]). Entities synced from other catalysts and mirrored
//! worlds are never queued. Off while the setting is empty.
//!
//! The queue is `ops.abgen_conversion`, one row per entity. Filling it is a
//! reconcile over the content and worlds tables ([`reconcile`]), not a hook
//! of the publish path: a pass runs every [`RECONCILE_EVERY`] and soon after
//! a notification on `new_deployment` or `world_authority`, which is only a
//! wake-up. One leased job (`abgen-conversion`, so one `serve` process)
//! reconciles, listens and sends. It claims a due row, sends the function
//! `{"entityId", "contentServerUrl", "satellite": false}` and records the
//! answer: 202 `sent`; 429, 5xx, a timeout or a transport error retry with a
//! doubling delay until [`MAX_ATTEMPTS`] (then `failed`); any other answer
//! `failed`, its body kept. One send is in flight at a time. A shutdown gives
//! the send in flight back as due.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::NaiveDateTime;
use dcl_metrics::{CounterFamily, Descriptor, GaugeFamily, Unit};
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
const PASS_LIMIT: usize = 100;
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
    "Asset-bundle function invocations by outcome: sent, retried or failed.",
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

pub const FAMILIES: &[Descriptor] = &[
    SENDS.descriptor,
    OPEN.descriptor,
    OLDEST_OPEN_AGE.descriptor,
];

/// Locally published Genesis entities that are active: not overwritten (no
/// `deleter_deployment`) and not unpublished (not tombstoned). `local_entities`
/// is the provenance of this node's own deploys; a synced entity has no row.
const QUEUE_CONTENT: &str = "\
INSERT INTO ops.abgen_conversion (entity_id, kind) \
SELECT d.entity_id, 'content' \
FROM content.local_entities le \
JOIN content.deployments d ON d.entity_id = le.entity_id \
WHERE le.tombstoned_at IS NULL \
  AND d.deleter_deployment IS NULL \
  AND d.entity_type IN ('scene', 'wearable', 'emote') \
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
        result
    }

    async fn work(&self, ctx: &JobContext) -> anyhow::Result<()> {
        let mut ticker = tokio::time::interval(TICK);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_reconcile: Option<Instant> = None;
        let mut woken = true;
        loop {
            tokio::select! {
                _ = ctx.cancel.cancelled() => return Ok(()),
                _ = ticker.tick() => {}
                _ = self.wake.notified() => woken = true,
            }
            let due = last_reconcile.is_none_or(|at| {
                at.elapsed() >= RECONCILE_EVERY || (woken && at.elapsed() >= MIN_GAP)
            });
            if due {
                last_reconcile = Some(Instant::now());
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
            if let Err(e) = self.send_due(&ctx.cancel).await {
                tracing::error!(job = JOB, error = %e, "sending failed");
                ctx.error(format!("send: {e}"));
            }
            if let Err(e) = self.record_open().await {
                tracing::warn!(job = JOB, error = %e, "the open rows were not counted");
            }
        }
    }

    /// Claims and sends due rows one at a time, at most [`PASS_LIMIT`], until
    /// none is due or `cancel` fires; a send in flight then is cut short and
    /// its claim given back.
    async fn send_due(&self, cancel: &CancellationToken) -> sqlx::Result<()> {
        for _ in 0..PASS_LIMIT {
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
                let sent = tokio::select! {
                    biased;
                    outcome = self.send(&row) => Some(outcome),
                    _ = cancel.cancelled() => None,
                };
                let Some(outcome) = sent else {
                    self.release(&row).await?;
                    tracing::info!(job = JOB, entity_id = %row.entity_id, "send cut short by shutdown; queued again");
                    break;
                };
                outcome
            };
            let state = self.finish(&row, &outcome).await?;
            let label = match state {
                "sent" => "sent",
                "queued" => "retried",
                _ => "failed",
            };
            SENDS.handle([label]).increment(1);
            tracing::info!(job = JOB, entity_id = %row.entity_id, kind = %row.kind, attempts = row.attempts, state, "asset-bundle function invoked");
        }
        Ok(())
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
    /// whose row another claim took. Answers the state written.
    async fn finish(&self, row: &Claimed, outcome: &Outcome) -> sqlx::Result<&'static str> {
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
            Outcome::Failed(error) => ("failed", now, Some(error.as_str())),
        };
        sqlx::query(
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
        .await?;
        Ok(state)
    }

    /// Gives a claim back unsent: `queued`, due now, the attempt uncounted.
    /// Fenced as [`Worker::finish`] is.
    async fn release(&self, row: &Claimed) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = 'queued', attempts = attempts - 1, next_attempt_at = $3, updated_at = $3 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Sets the open-rows gauges: the count and the age of the oldest.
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
        Ok(())
    }
}

/// Wakes `wake` at each subscription and at each notice on [`CHANNELS`] that
/// can mean a new local entity: a deployment of a scene, wearable or emote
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
        Some(("scene" | "wearable" | "emote" | "world", _))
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
