//! Asset-bundle conversion hand-off: every scene, wearable and emote this node
//! published itself (a Genesis scene, a wearable or an emote with a
//! `content.local_entities` row, and a world scene with no `mirror_source`) is
//! handed to the external abgen function named by
//! `ABGEN_LAMBDA_FUNCTION`, by an asynchronous Lambda invocation ([`lambda`]).
//! Entities synced from other catalysts and mirrored worlds are never queued.
//! Off while the setting is empty. A send that Lambda accepts is not a
//! conversion: the node then verifies the result on the asset-bundle CDN
//! ([`cdn`], `ABGEN_RESULT_CDN`) and sends again when none appears.
//!
//! The queue is `ops.abgen_conversion`, one row per entity. Filling it is a
//! reconcile over the content and worlds tables ([`reconcile`]), not a hook
//! of the publish path: a pass runs every [`RECONCILE_EVERY`] and soon after
//! a notification on `new_deployment` or `world_authority`, which only
//! requests a reconcile (the job's subscription is its own, a second one beside
//! the per-process listener of `serve_authority`, which exists only when LiveKit
//! or a scene host is configured and so cannot serve this job; it holds one
//! connection of the serve pool and is off on a single-connection pool, where the
//! periodic reconcile alone fills the queue); sending and counting run on a five-second tick. The
//! every-minute reconcile also sweeps the `sent`, `converted` and `failed` rows
//! of entities that are no longer active ([`sweep`]). One leased job (`abgen-conversion`, so one `serve` process)
//! reconciles, listens and sends. It claims a due row, sends the function
//! `{"entityId", "contentServerUrl"}` and records the answer: 202 `sent`;
//! 408, 429, 5xx and a connection that could not be made describe the function or the
//! network, and every other 4xx and a failure to obtain credentials describe the
//! configuration (the request is the same two strings for every entity), so none
//! is the entity's: the row stays `queued`, its attempt uncounted, and all sending
//! pauses with a delay that doubles from [`PAUSE_BASE`] to [`MAX_PAUSE`] and starts
//! over after the next accepted send. A timeout, or a connection that broke after it
//! was made, may have reached the function, which may have queued the event: the row
//! stays `queued` and sending pauses the same way, but the attempt is counted
//! ([`Outcome::Uncertain`]). Any other answer (a status that is neither a
//! success, a 4xx nor a 5xx) ends the row `failed`, with the status and the error
//! type kept. `attempts` therefore counts claims whose outcome was never recorded
//! or whose answer was lost, and a row claimed more than [`MAX_ATTEMPTS`] times
//! that way ends `failed` unsent. One send is in flight at a time, at most one a
//! second, and a pass ends at its first paused send. A send is bounded at about
//! 20 s, and its pacing wait is skipped on shutdown, so it normally finishes before
//! the process stops. Delivery is at least once: a process stopped mid-send, or a
//! `finish` that fails after a 202, sends the entity again when its claim expires,
//! and a row whose claim was taken that many times ends `failed`.
//!
//! A `sent` row awaits its result. Lambda retries a failed asynchronous event
//! twice and then drops it without telling the node, so the job reads the CDN
//! for the entity's manifests ([`Worker::verify_due`]): the first check comes
//! [`VERIFY_FIRST_DELAY`] after the send, then one every [`VERIFY_INTERVAL`],
//! at most [`VERIFY_PASS_LIMIT`] rows a pass. A result found ends the row
//! `converted`, and with `ASSET_BUNDLES_DIR` set the files its manifests list
//! are then published there and the manifests stored in
//! `ops.asset_bundle_manifests`, in a task of their own ([`cdn::Cdn::publish`]),
//! only while the entity is still held when that task's turn comes (the content
//! denylist and `explore::api::ab_cdn::entity_held`, since the send's check can be
//! hours old), best effort: a failed publication changes no row and is not retried (the
//! `/ab-cdn` route can still publish the manifest when its own upstream serves it). None [`VERIFY_WINDOW`] after the send queues the row for
//! another send, with its attempts back to 0, until [`MAX_SENDS`] sends are
//! spent; then the row ends `failed`. A check the CDN did not answer (an error
//! or an unreadable manifest) counts for nothing: the row is checked again
//! later, and a window that passed with no answer does not resend; but a result
//! unreadable [`VERIFY_GIVE_UP`] after the send ends the row `failed`. No more
//! than [`MAX_AWAITING`] rows await a result at once, so a large backlog is
//! sent at the pace the function converts it, not all into its event queue, and no
//! more than [`MAX_AWAITING_PER_OWNER`] of them belong to one owner (the world's name,
//! the deployer's address for a Genesis scene, and that address followed by
//! [`ITEMS_OWNER_SUFFIX`] for a wearable or an emote), so one publisher's backlog cannot
//! take every slot and a collection's items, sent ten at a time, do not hold back the same
//! deployer's scenes. Wearables and emotes together hold at most [`MAX_AWAITING_ITEMS`]
//! of the slots, so items that never get a result (below) cannot hold back every scene.
//!
//! The function refuses, with no manifest, an entity that a content server on its own
//! owner list also holds: that server's pipeline converts it. The invocation is
//! asynchronous, so the node does not see the refusal and asks no other server: such a
//! row is verified as any other. It ends `converted` when the owner's pipeline publishes
//! the manifests at the same keys, and `failed` ("no result appeared after 3 sends")
//! when none appears.
//!
//! A failure manifest on the CDN modified after the send ends that send's wait at
//! once ([`Seen::Failed`]): the row is sent again, or ends `failed` after the last
//! send, without waiting out [`VERIFY_WINDOW`]. It is final only when no earlier send
//! can still be running: `answered` counts the row's sends whose failure manifest was
//! seen, and the manifest answers the current send only when every earlier send was
//! answered so (`answered = sends - 1`). After a send ended by the window the function
//! may still hold or run it, and a later failure manifest may be its, so it counts as
//! not yet.
//!
//! A claimed row is checked before its send ([`Worker::held`]): an entity on the
//! content denylist, a Genesis entity with a pointer on it, a world an operator
//! blocked and a world on the name deny list are not sent. Such a row ends `skipped` with its reason in `last_error`,
//! its attempt uncounted and no invocation made. A `skipped` row is neither open
//! nor `failed`; the sweep deletes it after [`SKIPPED_RETENTION`], so the next
//! reconcile queues the entity again and the check is made again.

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
use crate::explore::publication::PublishedStore;
use crate::jobs::{JobContext, Jobs};
use crate::shared::cache::TtlMap;
use crate::shared::casts::ApproxF64;
use crate::shared::routing::get;
use crate::storage::Denylist;
use crate::worlds::core::names::NameDenyList;

mod cdn;
mod lambda;
#[cfg(test)]
mod tests;

use cdn::Seen;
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
/// The first pause after a refused configuration or a retryable failure, doubling to [`MAX_PAUSE`].
const PAUSE_BASE: Duration = Duration::from_secs(10);
/// The longest pause of all sending.
const MAX_PAUSE: Duration = Duration::from_secs(600);
/// Terminal rows one catch-up reconcile deletes at most.
const SWEEP_LIMIT: i64 = 100;
/// How long a `skipped` row stays before the sweep deletes it, so the entity
/// is queued and checked again.
const SKIPPED_RETENTION: Duration = Duration::from_secs(3600);
/// A claimed row is due again after this: a send is bounded far below it.
const SEND_LEASE: Duration = Duration::from_secs(300);
/// Sends of one entity that Lambda may accept before its row ends `failed`: the
/// first and two more, each after a verification window with no result.
const MAX_SENDS: i32 = 3;
/// The first check of a send's result: Lambda may hold the event while the
/// function is at its concurrency cap, and a conversion runs up to 15 minutes.
const VERIFY_FIRST_DELAY: Duration = Duration::from_secs(300);
/// The time between two checks of one row.
const VERIFY_INTERVAL: Duration = Duration::from_secs(300);
/// How long after a send its result is waited for, Lambda's own two retries
/// included, before the row is sent again.
const VERIFY_WINDOW: Duration = Duration::from_secs(3600);
/// How long after a send a result that cannot be read is waited for: past it the row ends
/// `failed`, so rows the CDN never answers cleanly do not hold the awaiting slots for good.
/// An outage shorter than this counts for nothing.
const VERIFY_GIVE_UP: Duration = Duration::from_secs(3 * 3600);
/// Rows one pass checks at most, each one or two CDN requests.
const VERIFY_PASS_LIMIT: i64 = 5;
/// The least time between two rows' checks, so the CDN sees no burst.
const VERIFY_GAP: Duration = Duration::from_millis(500);
/// Rows that await a result at most: while that many do, no row is claimed.
const MAX_AWAITING: i64 = 50;
/// Rows of one owner that await a result at most: while that many do, no queued row of that
/// owner is claimed and other owners' rows are.
const MAX_AWAITING_PER_OWNER: i64 = 10;
/// Rows of wearables and emotes that await a result at most, whatever their owners: while that
/// many do, no queued wearable or emote is claimed and scenes are, so scenes keep at least
/// `MAX_AWAITING - MAX_AWAITING_ITEMS` slots.
const MAX_AWAITING_ITEMS: i64 = 30;
/// Ends the `owner` of a wearable's or an emote's row, after the deployer's address: the row
/// counts toward [`MAX_AWAITING_ITEMS`], and toward a per-owner cap apart from the deployer's
/// scenes. A world's name holds no `:`, so no world row ends with it.
const ITEMS_OWNER_SUFFIX: &str = ":items";
/// Claims of one send whose outcome was never recorded or whose answer was lost (the worker died) before the row
/// ends `failed` unsent.
const MAX_ATTEMPTS: i32 = 12;
/// The function's answer kept in `last_error`, at most.
const ERROR_TEXT_CAP: usize = 8 * 1024;
/// How long the status document is reused, so any number of callers cost one
/// small query in that time.
const STATUS_TTL: Duration = Duration::from_secs(10);
/// The status document's path.
const STATUS_PATH: &str = "/abgen-conversion/status";
/// An idle listener is asked a statement this often, so a session that ended
/// without an error is noticed.
const LISTENER_IDLE: Duration = Duration::from_secs(60);
const CHANNELS: [&str; 2] = ["new_deployment", "world_authority"];

const SENDS: CounterFamily<1> = CounterFamily::new(
    "abgen_conversion_sends_total",
    "Asset-bundle function invocations by outcome: sent, retried (the function or the network failed; sending pauses), blocked (the configuration was refused; sending pauses) or failed; skipped counts entities held back without an invocation.",
    None,
    &["outcome"],
);
const VERIFICATIONS: CounterFamily<1> = CounterFamily::new(
    "abgen_conversion_verifications_total",
    "Checks of a sent entity's result on the asset-bundle CDN by outcome: converted, resent (no result by the end of the window), failed (no result after the last send) or unknown (the CDN gave no answer to count).",
    None,
    &["outcome"],
);
const AWAITING: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_awaiting_rows",
    "Entities the asset-bundle function accepted whose result is not yet found on the CDN; reported by the process holding the job.",
    None,
    &[],
);
const OPEN: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_open_rows",
    "Entities queued or being sent to the asset-bundle function; reported by the process holding the job.",
    None,
    &[],
);
const OLDEST_OPEN_AGE: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_oldest_open_age_seconds",
    "Age of the oldest queued or in-flight entity, from when it was queued or queued again for a resend; reported by the process holding the job.",
    Some(Unit::Seconds),
    &[],
);

const FAILED: GaugeFamily<0> = GaugeFamily::new(
    "abgen_conversion_failed_rows",
    "Entities whose send got an answer that is neither an acceptance, a retryable failure nor a refused configuration, that were claimed past the attempt bound without a recorded outcome, or that had no result after their last send; reported by the process holding the job.",
    None,
    &[],
);

pub const FAMILIES: &[Descriptor] = &[
    SENDS.descriptor,
    VERIFICATIONS.descriptor,
    AWAITING.descriptor,
    OPEN.descriptor,
    OLDEST_OPEN_AGE.descriptor,
    FAILED.descriptor,
];

/// The entity types of `content.deployments` the hand-off converts, as an SQL
/// list. A local deploy records provenance for these types alone
/// (`content::write_deployer::records_provenance`), but the hand-off states its own:
/// a row of another type that has provenance is not queued.
macro_rules! converted_types {
    () => {
        "('scene', 'wearable', 'emote')"
    };
}

/// Locally published Genesis scenes, wearables and emotes that are active: not
/// overwritten (no `deleter_deployment`) and not unpublished (not tombstoned), and not denied by
/// the operator's denylist table (`content.denylist`, entity id or a pointer
/// compared case-insensitively): the remote lists exist only in memory and are
/// checked when a row is claimed. `local_entities` is the provenance of this node's own
/// deploys; a synced entity has no row. The owner is the deployer's lowercased address,
/// followed by `$2` ([`ITEMS_OWNER_SUFFIX`]) for a wearable or an emote.
const QUEUE_CONTENT: &str = concat!(
    "\
INSERT INTO ops.abgen_conversion (entity_id, kind, owner) \
SELECT d.entity_id, 'content', \
       lower(d.deployer_address) || CASE WHEN d.entity_type = 'scene' THEN '' ELSE $2 END \
FROM content.local_entities le \
JOIN content.deployments d ON d.entity_id = le.entity_id \
WHERE le.tombstoned_at IS NULL \
  AND d.deleter_deployment IS NULL \
  AND d.entity_type IN ",
    converted_types!(),
    " \
  AND NOT EXISTS (SELECT 1 FROM content.denylist dl WHERE dl.id = d.entity_id) \
  AND NOT EXISTS (SELECT 1 FROM unnest(d.entity_pointers) p \
                  JOIN content.denylist dl ON lower(dl.id) = lower(p)) \
  AND NOT EXISTS (SELECT 1 FROM ops.abgen_conversion q WHERE q.entity_id = d.entity_id) \
ORDER BY le.published_at DESC, d.entity_id \
LIMIT $1 \
ON CONFLICT (entity_id) DO NOTHING"
);

/// World scenes this node hosts as its own publish: a replaced or undeployed
/// scene has no row, and a mirrored one has a `mirror_source`. A world an
/// operator blocked (`worlds.worlds.blocked_since`) is left out until it is
/// unblocked, and so is an entity id on the operator's denylist.
const QUEUE_WORLDS: &str = "\
INSERT INTO ops.abgen_conversion (entity_id, kind, owner) \
SELECT s.entity_id, 'world', s.world_name \
FROM worlds.world_scenes s \
WHERE s.mirror_source IS NULL \
  AND NOT EXISTS (SELECT 1 FROM worlds.worlds w \
                  WHERE w.name = s.world_name AND w.blocked_since IS NOT NULL) \
  AND NOT EXISTS (SELECT 1 FROM content.denylist dl WHERE dl.id = s.entity_id) \
  AND NOT EXISTS (SELECT 1 FROM ops.abgen_conversion q WHERE q.entity_id = s.entity_id) \
ORDER BY s.created_at DESC, s.entity_id \
LIMIT $1 \
ON CONFLICT (entity_id) DO NOTHING";

/// The `sent`, `converted` and `failed` rows of entities that are no longer
/// active (the negation of
/// [`QUEUE_CONTENT`] and [`QUEUE_WORLDS`]) and the `skipped` rows last updated
/// before `$2`.
const SWEEP: &str = concat!(
    "\
DELETE FROM ops.abgen_conversion \
WHERE entity_id IN ( \
  SELECT c.entity_id FROM ops.abgen_conversion c \
  WHERE (c.status = 'skipped' AND c.updated_at < $2) \
     OR (c.status IN ('sent', 'converted', 'failed') \
    AND ((c.kind = 'content' AND NOT EXISTS ( \
            SELECT 1 FROM content.local_entities le \
            JOIN content.deployments d ON d.entity_id = le.entity_id \
            WHERE le.entity_id = c.entity_id \
              AND le.tombstoned_at IS NULL \
              AND d.deleter_deployment IS NULL \
              AND d.entity_type IN ",
    converted_types!(),
    ")) \
      OR (c.kind = 'world' AND NOT EXISTS ( \
            SELECT 1 FROM worlds.world_scenes s \
            WHERE s.entity_id = c.entity_id AND s.mirror_source IS NULL)))) \
  ORDER BY c.updated_at, c.entity_id \
  LIMIT $1)"
);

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
/// row yet. Inserts nothing for an entity already queued, sent, converted or failed.
pub(crate) async fn reconcile(pool: &PgPool, limit: i64) -> sqlx::Result<Reconciled> {
    let content = sqlx::query(QUEUE_CONTENT)
        .bind(limit)
        .bind(ITEMS_OWNER_SUFFIX)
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

/// Deletes up to `limit` rows, the oldest first: `sent`, `converted` or `failed` rows whose
/// entity no longer passes the queueing filters of [`reconcile`], and `skipped`
/// rows older than [`SKIPPED_RETENTION`]. A `queued` or `sending` row is never
/// deleted. Answers the rows deleted.
pub(crate) async fn sweep(pool: &PgPool, limit: i64) -> sqlx::Result<u64> {
    let cutoff = now() - chrono::Duration::from_std(SKIPPED_RETENTION).unwrap_or_default();
    Ok(sqlx::query(SWEEP)
        .bind(limit)
        .bind(cutoff)
        .execute(pool)
        .await?
        .rows_affected())
}

/// Starts the conversion job when `ABGEN_LAMBDA_FUNCTION` is set. The ARN, the
/// credentials and `PUBLIC_URL` are checked here, so a node that cannot run
/// the hand-off does not start. `names` and `denylist` are the node's own
/// world name deny list and content denylist, the instances its routes consult;
/// `published` is the `/ab-cdn` route's store of `ASSET_BUNDLES_DIR`, when set,
/// where finished conversions are published.
pub fn start(
    config: &Config,
    pool: &PgPool,
    jobs: &Jobs,
    names: Arc<NameDenyList>,
    denylist: Arc<Denylist>,
    published: Option<PublishedStore>,
) -> anyhow::Result<()> {
    let Some(raw) = Config::non_empty(&config.admin.abgen_lambda_function) else {
        return Ok(());
    };
    let function = lambda::FunctionArn::parse(&raw).map_err(anyhow::Error::msg)?;
    anyhow::ensure!(
        Config::non_empty(&config.node.public_url).is_some(),
        "ABGEN_LAMBDA_FUNCTION is set but PUBLIC_URL is not: the function reads each entity \
         from this node's public address"
    );
    let results = Config::non_empty(&config.admin.abgen_result_cdn).context(
        "ABGEN_LAMBDA_FUNCTION is set but ABGEN_RESULT_CDN is not: the node verifies each \
         conversion at the address the function publishes its results to",
    )?;
    let cdn = cdn::Cdn::new(&results)?;
    let credentials = lambda::CredentialSource::from_env(&|key| std::env::var(key).ok())?;
    let origin = function.origin();
    let invoker = lambda::Invoker::new(function, credentials, origin)
        .context("building the asset-bundle function client")?;
    if !listens(pool) {
        tracing::info!(
            job = JOB,
            "no deployment subscription for a single-connection pool; the periodic reconcile \
             queues new entities"
        );
    }
    // The function reads from this address and accepts only content hosts on its own
    // allowlist, by exact host match: a change of this node's public host reaches that
    // allowlist first, or sends are accepted and the conversions fail in the function.
    let own = config.node.own_url();
    let worker = Arc::new(Worker {
        pool: pool.clone(),
        invoker,
        cdn,
        published,
        content_url: format!("{own}/content"),
        worlds_url: format!("{own}/worlds-content-server"),
        names,
        denylist,
        wake: Notify::new(),
        send_gap: SEND_GAP,
        verify_gap: VERIFY_GAP,
        pause: Mutex::new(Pause::default()),
    });
    worker.spawn(jobs);
    tracing::info!("handing locally published entities to the asset-bundle function");
    Ok(())
}

struct Worker {
    pool: PgPool,
    invoker: lambda::Invoker,
    /// The CDN a conversion's result is read from.
    cdn: cdn::Cdn,
    /// `ASSET_BUNDLES_DIR`'s publications, where a finished conversion is published.
    published: Option<PublishedStore>,
    /// The content address the function receives for a Genesis scene, a wearable or an emote.
    content_url: String,
    /// The content address the function receives for a world scene.
    worlds_url: String,
    /// The DAO name deny list and `BLOCKED_WORLD_NAMES`, as the worlds routes apply them.
    names: Arc<NameDenyList>,
    /// The content denylist the node's routes consult, remote lists included.
    denylist: Arc<Denylist>,
    /// Set by the listener: a deployment or a world change committed.
    wake: Notify,
    /// The least time between two sends.
    send_gap: Duration,
    /// The least time between two rows' verification checks.
    verify_gap: Duration,
    pause: Mutex<Pause>,
}

/// What the send loop remembers between passes.
#[derive(Default)]
struct Pause {
    /// No send before this, after a refused configuration or a retryable failure.
    until: Option<Instant>,
    /// The last pause's length; zero after a send succeeded.
    delay: Duration,
    last_send: Option<Instant>,
}

struct Claimed {
    entity_id: String,
    kind: String,
    attempts: i32,
    /// The accepted sends when the row was claimed: with `attempts`, the claim's identity,
    /// since a resend starts the attempts over.
    sends: i32,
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
            _ = async {
                if listens(&self.pool) {
                    listen(&self.pool, &self.wake).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => Ok(()),
            result = self.work(ctx) => result,
        };
        OPEN.handle([]).set(0.0);
        AWAITING.handle([]).set(0.0);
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
            let due =
                catch_up || (woken && last_reconcile.is_none_or(|at| at.elapsed() >= MIN_GAP));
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
                if let Err(e) = self.verify_due(&ctx.cancel).await {
                    tracing::error!(job = JOB, error = %e, "verifying failed");
                    ctx.error(format!("verify: {e}"));
                }
                if let Err(e) = self.record_open().await {
                    tracing::warn!(job = JOB, error = %e, "the open rows were not counted");
                }
            }
        }
    }

    /// Claims and sends due rows one at a time, at most [`PASS_LIMIT`], until
    /// none is due, `cancel` fires between two rows, sending is paused or a
    /// send is blocked or retryable: the row is released with its attempt uncounted (kept
    /// counted when the request may have reached the function) and
    /// all sending pauses ([`Worker::pause_sending`]). A send is bounded by the
    /// credentials and request timeouts, about 20 s, and the pacing wait is
    /// skipped once `cancel` fires.
    async fn send_due(&self, cancel: &CancellationToken) -> sqlx::Result<()> {
        if self
            .pause
            .lock()
            .until
            .is_some_and(|until| until > Instant::now())
        {
            return Ok(());
        }
        for _ in 0..PASS_LIMIT {
            if self.awaiting().await? >= MAX_AWAITING {
                break;
            }
            self.wait_for_gap(cancel).await;
            if cancel.is_cancelled() {
                break;
            }
            let Some(row) = self.claim().await? else {
                break;
            };
            if let Some(reason) = self.held(&row).await? {
                if self.skip(&row, &reason).await? {
                    SENDS.handle(["skipped"]).increment(1);
                    tracing::info!(job = JOB, entity_id = %row.entity_id, kind = %row.kind, reason = %reason, "asset-bundle conversion skipped");
                } else {
                    tracing::warn!(job = JOB, entity_id = %row.entity_id, attempts = row.attempts, "discarded a stale skip: the claim had been taken again");
                }
                continue;
            }
            let outcome = if row.attempts > MAX_ATTEMPTS {
                // The last allowed send never recorded its outcome (its worker
                // died): the row ends here rather than being sent past the bound.
                Outcome::Failed(
                    "the attempts were spent and the last outcome was not recorded".into(),
                )
            } else {
                let outcome = self.send(&row).await;
                self.pause.lock().last_send = Some(Instant::now());
                outcome
            };
            if let Outcome::Blocked(reason) | Outcome::Retry(reason) | Outcome::Uncertain(reason) =
                &outcome
            {
                let label = if matches!(outcome, Outcome::Blocked(_)) {
                    "blocked"
                } else {
                    "retried"
                };
                // Pause first: a database error below must not leave sending unpaused.
                self.pause_sending(reason);
                SENDS.handle([label]).increment(1);
                if matches!(outcome, Outcome::Uncertain(_)) {
                    self.hold(&row, reason).await?;
                } else {
                    self.release(&row, reason).await?;
                }
                break;
            }
            let Some(state) = self.finish(&row, &outcome).await? else {
                tracing::warn!(job = JOB, entity_id = %row.entity_id, attempts = row.attempts, "discarded a stale outcome: the claim had been taken again");
                continue;
            };
            if state == "sent" {
                self.pause.lock().delay = Duration::ZERO;
            }
            let label = if state == "sent" { "sent" } else { "failed" };
            SENDS.handle([label]).increment(1);
            tracing::info!(job = JOB, entity_id = %row.entity_id, kind = %row.kind, attempts = row.attempts, state, "asset-bundle function invoked");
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
    /// [`MAX_PAUSE`] and starting over after an accepted send; logged once for each pause.
    fn pause_sending(&self, reason: &str) {
        let mut pause = self.pause.lock();
        pause.delay = if pause.delay.is_zero() {
            PAUSE_BASE
        } else {
            pause.delay.saturating_mul(2).min(MAX_PAUSE)
        };
        pause.until = Some(Instant::now() + pause.delay);
        tracing::warn!(
            job = JOB,
            reason,
            pause_secs = pause.delay.as_secs(),
            "sending to the asset-bundle function is paused"
        );
    }

    async fn claim(&self) -> sqlx::Result<Option<Claimed>> {
        let now = now();
        // A row whose owner already has the cap of rows awaiting a result is skipped, so other
        // owners' rows are claimed, and so is a wearable or an emote while items hold their cap
        // of those rows. Both counts read the `sent` rows, at most `MAX_AWAITING` of them.
        let row: Option<(String, String, i32, i32)> = sqlx::query_as(
            "UPDATE ops.abgen_conversion \
             SET status = 'sending', attempts = attempts + 1, next_attempt_at = $2, updated_at = $1 \
             WHERE entity_id = (SELECT entity_id FROM ops.abgen_conversion \
                                WHERE status IN ('queued', 'sending') AND next_attempt_at <= $1 \
                                  AND (owner IS NULL OR owner NOT IN ( \
                                       SELECT owner FROM ops.abgen_conversion \
                                       WHERE status = 'sent' AND owner IS NOT NULL \
                                       GROUP BY owner HAVING count(*) >= $3)) \
                                  AND (owner IS NULL OR owner NOT LIKE ('%' || $5) OR ( \
                                       SELECT count(*) FROM ops.abgen_conversion \
                                       WHERE status = 'sent' AND owner LIKE ('%' || $5)) < $4) \
                                ORDER BY next_attempt_at, entity_id LIMIT 1 FOR UPDATE SKIP LOCKED) \
             RETURNING entity_id, kind, attempts, sends",
        )
        .bind(now)
        .bind(now + chrono::Duration::from_std(SEND_LEASE).unwrap_or_default())
        .bind(MAX_AWAITING_PER_OWNER)
        .bind(MAX_AWAITING_ITEMS)
        .bind(ITEMS_OWNER_SUFFIX)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|(entity_id, kind, attempts, sends)| Claimed {
            entity_id,
            kind,
            attempts,
            sends,
        }))
    }

    /// Why the entity is not sent, when it is held back: its id is on the
    /// content denylist; for a Genesis entity, a pointer of its deployment is on it
    /// (compared case-insensitively) or it is no longer an active local scene, wearable or emote; for a
    /// world scene, every local world scene hosting it is in a world an operator
    /// blocked or one on the name deny list, or none hosts it any more. The node
    /// would refuse the function the entity or its files, so an invocation would only
    /// fail. `None` sends the row.
    /// A world the owner's storage quota blocked is not held: its block
    /// ends with the owner's quota, has a grace period, and is read through
    /// the live name holder, which is not this job's to resolve.
    async fn held(&self, row: &Claimed) -> sqlx::Result<Option<String>> {
        if self.denylist.contains(&row.entity_id) {
            return Ok(Some("the entity is on the content denylist".to_string()));
        }
        if row.kind != "world" {
            // A resend can reach an entity that was overwritten or unpublished since its
            // last send and that the sweep has not deleted: the queueing predicate again,
            // which also yields the pointers the node refuses when the operator denied one.
            let pointers: Option<Vec<String>> = sqlx::query_scalar(concat!(
                "SELECT d.entity_pointers FROM content.local_entities le \
                 JOIN content.deployments d ON d.entity_id = le.entity_id \
                 WHERE le.entity_id = $1 AND le.tombstoned_at IS NULL \
                   AND d.deleter_deployment IS NULL AND d.entity_type IN ",
                converted_types!()
            ))
            .bind(&row.entity_id)
            .fetch_optional(&self.pool)
            .await?;
            let Some(pointers) = pointers else {
                return Ok(Some("the entity is no longer active".to_string()));
            };
            if pointers
                .iter()
                .any(|pointer| self.denylist.denies_pointer(&pointer.to_lowercase()))
            {
                return Ok(Some(
                    "a pointer of the entity is on the content denylist".to_string(),
                ));
            }
            return Ok(None);
        }
        let worlds: Vec<(String, bool)> = sqlx::query_as(
            "SELECT s.world_name, w.blocked_since IS NOT NULL \
             FROM worlds.world_scenes s \
             JOIN worlds.worlds w ON w.name = s.world_name \
             WHERE s.entity_id = $1 AND s.mirror_source IS NULL \
             ORDER BY s.world_name",
        )
        .bind(&row.entity_id)
        .fetch_all(&self.pool)
        .await?;
        let mut reason = Some("no local world scene hosts the entity".to_string());
        for (name, blocked) in worlds {
            if blocked {
                reason = Some("the world is blocked by an operator".to_string());
            } else if !self.names.check_name_deny_list(&self.pool, &name).await {
                reason = Some("the world name is on the name deny list".to_string());
            } else {
                return Ok(None);
            }
        }
        Ok(reason)
    }

    /// Ends a claim unsent as `skipped`, the attempt uncounted and `reason`
    /// kept. Fenced as [`Worker::finish`] is; answers whether the row was written.
    async fn skip(&self, row: &Claimed, reason: &str) -> sqlx::Result<bool> {
        let written = sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = 'skipped', attempts = attempts - 1, next_attempt_at = $3, \
                 last_error = $4, updated_at = $3 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2 AND sends = $5",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(now())
        .bind(capped(reason))
        .bind(row.sends)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(written > 0)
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
    async fn finish(&self, row: &Claimed, outcome: &Outcome) -> sqlx::Result<Option<&'static str>> {
        let now = now();
        let (state, next, error): (&'static str, NaiveDateTime, Option<&str>) = match outcome {
            Outcome::Sent => (
                "sent",
                now + chrono::Duration::from_std(VERIFY_FIRST_DELAY).unwrap_or_default(),
                None,
            ),
            // `send_due` releases or holds a retryable, uncertain or blocked outcome instead
            // of finishing it.
            Outcome::Failed(error)
            | Outcome::Blocked(error)
            | Outcome::Retry(error)
            | Outcome::Uncertain(error) => ("failed", now, Some(error.as_str())),
        };
        let written = sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = $3, next_attempt_at = $4, last_error = $5, updated_at = $6, \
                 sends = sends + CASE WHEN $3 = 'sent' THEN 1 ELSE 0 END, \
                 sent_at = CASE WHEN $3 = 'sent' THEN $6 ELSE sent_at END \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2 AND sends = $7",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(state)
        .bind(next)
        .bind(error.map(capped))
        .bind(now)
        .bind(row.sends)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok((written > 0).then_some(state))
    }

    /// Gives a claim back unsent for a refused configuration or a retryable failure:
    /// `queued`, due now, the attempt uncounted, `reason` kept. Fenced as [`Worker::finish`] is.
    async fn release(&self, row: &Claimed, reason: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = 'queued', attempts = attempts - 1, next_attempt_at = $3, \
                 last_error = $4, updated_at = $3 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2 AND sends = $5",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(now())
        .bind(capped(reason))
        .bind(row.sends)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Gives a claim back for a send whose request may have reached the function:
    /// `queued`, due now, the attempt counted, `reason` kept. Fenced as [`Worker::finish`] is.
    async fn hold(&self, row: &Claimed, reason: &str) -> sqlx::Result<()> {
        sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = 'queued', next_attempt_at = $3, last_error = $4, updated_at = $3 \
             WHERE entity_id = $1 AND status = 'sending' AND attempts = $2 AND sends = $5",
        )
        .bind(&row.entity_id)
        .bind(row.attempts)
        .bind(now())
        .bind(capped(reason))
        .bind(row.sends)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Rows that await a result: `sent`.
    async fn awaiting(&self) -> sqlx::Result<i64> {
        sqlx::query_scalar("SELECT count(*) FROM ops.abgen_conversion WHERE status = 'sent'")
            .fetch_one(&self.pool)
            .await
    }

    /// Checks up to [`VERIFY_PASS_LIMIT`] due `sent` rows on the CDN, the
    /// longest due first, [`Worker::verify_gap`] apart. A result ends the row
    /// `converted`. A failure manifest newer than the send ends the wait at once when no
    /// earlier send can still be running (`answered = sends - 1`): the
    /// row is queued for another send, or ends `failed` when [`MAX_SENDS`] sends were
    /// accepted; otherwise it counts as not yet. The CDN answering that none exists ends the wait only when
    /// [`VERIFY_WINDOW`] has passed since the send: then the row is queued for
    /// another send, or ends `failed` when [`MAX_SENDS`] sends were accepted. A
    /// row the CDN did not answer for is checked again later and the pass
    /// ends, as an unreachable function ends a send pass. Each write is
    /// fenced by the `sends` count the row was read with, and every outcome
    /// moves `next_attempt_at`, so a row is never checked twice in a tick.
    async fn verify_due(&self, cancel: &CancellationToken) -> sqlx::Result<()> {
        let started = now();
        let due: Vec<(String, i32, i32, NaiveDateTime)> = sqlx::query_as(
            // `sent_at` is set with every `sent`; the fallback, `queued_at`, only keeps the read total and
            // does not move with a check, so a row without a `sent_at` still ages out.
            "SELECT entity_id, sends, answered, COALESCE(sent_at, queued_at) FROM ops.abgen_conversion \
             WHERE status = 'sent' AND next_attempt_at <= $1 \
             ORDER BY next_attempt_at, entity_id LIMIT $2",
        )
        .bind(started)
        .bind(VERIFY_PASS_LIMIT)
        .fetch_all(&self.pool)
        .await?;
        let recheck = started + chrono::Duration::from_std(VERIFY_INTERVAL).unwrap_or_default();
        let window = chrono::Duration::from_std(VERIFY_WINDOW).unwrap_or_default();
        let give_up = chrono::Duration::from_std(VERIFY_GIVE_UP).unwrap_or_default();
        for (index, (entity_id, sends, answered, sent_at)) in due.into_iter().enumerate() {
            if index > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(self.verify_gap) => {}
                    _ = cancel.cancelled() => {}
                }
            }
            if cancel.is_cancelled() {
                break;
            }
            let seen = tokio::select! {
                _ = cancel.cancelled() => break,
                seen = self.cdn.seen(&entity_id, sent_at) => seen,
            };
            // A failure manifest answers the current send only when every earlier send was
            // answered by one too: an earlier send that the window ended may still be running,
            // and the manifest may be its.
            let seen = match seen {
                Seen::Failed if answered != sends - 1 => Seen::Absent,
                other => other,
            };
            let over = now() >= sent_at + window;
            let given_up = now() >= sent_at + give_up;
            let (outcome, state, next, error) = match &seen {
                Seen::Converted(_) => ("converted", "converted", started, None),
                Seen::Failed if sends >= MAX_SENDS => (
                    "failed",
                    "failed",
                    started,
                    Some(format!("the conversion failed after {sends} sends")),
                ),
                Seen::Failed => (
                    "resent",
                    "queued",
                    started,
                    Some(format!("the conversion failed after send {sends}")),
                ),
                Seen::Absent if over && sends >= MAX_SENDS => (
                    "failed",
                    "failed",
                    started,
                    Some(format!("no result appeared after {sends} sends")),
                ),
                Seen::Absent if over => (
                    "resent",
                    "queued",
                    started,
                    Some(format!(
                        "no result {} minutes after send {sends}",
                        VERIFY_WINDOW.as_secs() / 60
                    )),
                ),
                Seen::Absent => ("waiting", "sent", recheck, None),
                Seen::Unknown(reason) if given_up => {
                    tracing::warn!(job = JOB, %entity_id, %reason, "the conversion's result could not be read");
                    (
                        "failed",
                        "failed",
                        started,
                        Some(format!(
                            "the result could not be read {} hours after send {sends}",
                            VERIFY_GIVE_UP.as_secs() / 3600
                        )),
                    )
                }
                Seen::Unknown(reason) => {
                    tracing::warn!(job = JOB, %entity_id, %reason, "the conversion's result was not read");
                    ("unknown", "sent", recheck, None)
                }
            };
            let written = self
                .settle(
                    &entity_id,
                    sends,
                    state,
                    next,
                    error.as_deref(),
                    matches!(seen, Seen::Failed),
                )
                .await?;
            if !written {
                tracing::warn!(job = JOB, %entity_id, sends, "discarded a stale verification: the row had changed");
                continue;
            }
            if let (Seen::Converted(manifests), Some(published)) = (seen, &self.published) {
                let keys = manifests.into_iter().map(|(key, _)| key).collect();
                self.spawn_publication(&entity_id, published.clone(), keys, cancel.clone());
            }
            if outcome != "waiting" {
                VERIFICATIONS.handle([outcome]).increment(1);
                tracing::info!(job = JOB, %entity_id, sends, outcome, "asset-bundle conversion checked");
            }
            if outcome == "unknown" {
                break;
            }
        }
        Ok(())
    }

    /// Publishes a finished conversion's manifests and their files in a task of its
    /// own, so a slow CDN does not hold the verification pass; it ends with the lease.
    /// The entity is published only while held when its turn comes: not on the
    /// content denylist the node's routes consult and held by the `/ab-cdn` rule
    /// (`explore::api::ab_cdn::entity_held`), since the send-time check
    /// ([`Worker::held`]) may be hours old; both are asked again right before
    /// each manifest's write, and the denylist around each file's publication.
    fn spawn_publication(
        &self,
        entity_id: &str,
        published: PublishedStore,
        keys: Vec<String>,
        cancel: CancellationToken,
    ) {
        let cdn = self.cdn.clone();
        let (pool, denylist) = (self.pool.clone(), self.denylist.clone());
        let entity = entity_id.to_string();
        let manifests = crate::explore::publication::manifests::PgManifests::new(pool.clone());
        tokio::spawn(async move {
            let held = || async {
                if denylist.contains(&entity) {
                    return Ok(false);
                }
                Ok(crate::explore::api::ab_cdn::entity_held(&pool, &entity).await?)
            };
            tokio::select! {
                _ = cancel.cancelled() => {}
                () = cdn.publish(&published, &manifests, &entity, keys, held, |e| denylist.contains(e)) => {}
            }
        });
    }

    /// Writes a verification's outcome on a `sent` row that still has `sends`
    /// accepted sends; `queued` also starts the next send's attempts over, and
    /// `answered` counts the send as answered by a failure manifest.
    /// Answers whether the row was written.
    async fn settle(
        &self,
        entity_id: &str,
        sends: i32,
        state: &str,
        next: NaiveDateTime,
        error: Option<&str>,
        answered: bool,
    ) -> sqlx::Result<bool> {
        let written = sqlx::query(
            "UPDATE ops.abgen_conversion \
             SET status = $3, next_attempt_at = $4, last_error = $5, updated_at = $6, \
                 attempts = CASE WHEN $3 = 'queued' THEN 0 ELSE attempts END, \
                 answered = answered + CASE WHEN $7 THEN 1 ELSE 0 END, \
                 queued_at = CASE WHEN $3 = 'queued' THEN $6 ELSE queued_at END \
             WHERE entity_id = $1 AND status = 'sent' AND sends = $2",
        )
        .bind(entity_id)
        .bind(sends)
        .bind(state)
        .bind(next)
        .bind(error.map(capped))
        .bind(now())
        .bind(answered)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(written > 0)
    }

    /// Sets the gauges: the open rows, the age of the oldest, the rows awaiting
    /// a result, the failed rows.
    async fn record_open(&self) -> sqlx::Result<()> {
        let counts = counts(&self.pool).await?;
        OPEN.handle([]).set(counts.open.approx_f64());
        OLDEST_OPEN_AGE
            .handle([])
            .set(counts.oldest_open_age_seconds.approx_f64());
        AWAITING.handle([]).set(counts.awaiting.approx_f64());
        FAILED.handle([]).set(counts.failed.approx_f64());
        Ok(())
    }
}

/// What the queue holds, as the gauges and [`status_router`] report it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Rows `queued` or `sending`.
    pub open: i64,
    /// Seconds since the oldest open row was queued, or queued again for a resend; 0 with none.
    pub oldest_open_age_seconds: i64,
    /// Rows `sent`, awaiting their result.
    pub awaiting: i64,
    /// Rows `failed`.
    pub failed: i64,
}

/// One statement, four counts, each over a partial index of its own states.
pub(crate) async fn counts(pool: &PgPool) -> sqlx::Result<Counts> {
    let (open, oldest, awaiting, failed): (i64, Option<i64>, i64, i64) = sqlx::query_as(
        "SELECT \
           (SELECT count(*) FROM ops.abgen_conversion WHERE status IN ('queued', 'sending')), \
           (SELECT EXTRACT(EPOCH FROM ($1::timestamp - min(queued_at)))::bigint \
              FROM ops.abgen_conversion WHERE status IN ('queued', 'sending')), \
           (SELECT count(*) FROM ops.abgen_conversion WHERE status = 'sent'), \
           (SELECT count(*) FROM ops.abgen_conversion WHERE status = 'failed')",
    )
    .bind(now())
    .fetch_one(pool)
    .await?;
    Ok(Counts {
        open,
        oldest_open_age_seconds: oldest.unwrap_or(0).max(0),
        awaiting,
        failed,
    })
}

/// `GET /abgen-conversion/status`: the queue's counts and nothing else, for a
/// check outside the node. Unauthenticated and read-only: no entity id, no
/// error text. It reads the table, so any `serve` replica answers it, not only
/// the one holding the job, and a short cache bounds the queries. Disabled,
/// `ABGEN_LAMBDA_FUNCTION` unset, it answers `enabled: false` and zeros
/// without reading the table.
pub fn status_router(config: &Config, pool: &PgPool) -> axum::Router {
    let enabled = Config::non_empty(&config.admin.abgen_lambda_function).is_some();
    status_router_for(enabled, pool.clone())
}

fn status_router_for(enabled: bool, pool: PgPool) -> axum::Router {
    let cache: Arc<TtlMap<(), Counts>> = Arc::new(TtlMap::new(STATUS_TTL));
    axum::Router::new().route(
        STATUS_PATH,
        get(move || {
            let cache = cache.clone();
            let pool = pool.clone();
            async move {
                use axum::http::{StatusCode, header};
                use axum::response::IntoResponse;
                let counts = if enabled {
                    match cache.get_or_fetch((), || counts(&pool)).await {
                        Ok(counts) => counts,
                        Err(e) => {
                            tracing::warn!(error = %e, "the conversion status was not read");
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                [(header::CACHE_CONTROL, "no-store")],
                                axum::Json(serde_json::json!({ "error": "unavailable" })),
                            )
                                .into_response();
                        }
                    }
                } else {
                    Counts::default()
                };
                (
                    [(header::CACHE_CONTROL, "public, max-age=10")],
                    axum::Json(serde_json::json!({
                        "enabled": enabled,
                        "open": counts.open,
                        "oldestOpenAgeSeconds": counts.oldest_open_age_seconds,
                        "awaitingVerification": counts.awaiting,
                        "failed": counts.failed,
                    })),
                )
                    .into_response()
            }
        }),
    )
}

/// Whether the pool can spare a connection for the subscription, which holds one for the
/// lease: not a single-connection pool, as `serve_authority` guards its own. The guard
/// counts only this subscription. Each listener of the process holds one connection, so
/// on a pool of two with `serve_authority`'s listener also running none is left for queries;
/// the guard only keeps this job from taking the last connection, and the pool is sized
/// above the number of listeners.
fn listens(pool: &PgPool) -> bool {
    pool.options().get_max_connections() >= 2
}

/// Wakes `wake` at each subscription and at each notice on [`CHANNELS`] that
/// can mean a new local entity: a deployment of a scene, a wearable or an emote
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
        tracing::warn!(
            job = JOB,
            ?ended,
            "conversion listener disconnected; it subscribes again"
        );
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

fn capped(text: &str) -> String {
    text[..text.floor_char_boundary(ERROR_TEXT_CAP)].to_string()
}

fn now() -> NaiveDateTime {
    chrono::Utc::now().naive_utc()
}
