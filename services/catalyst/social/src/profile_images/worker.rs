//! `catalyst profile-images`: draws the pictures the profile image jobs ask
//! for ([`super::jobs`]) and stores them where `/profile-images` reads them.
//!
//! One loop claims jobs and runs the renderer, one run at a time: a run
//! starts when a job is due and none is in progress, and ends when its
//! avatars are drawn, so an idle worker runs no renderer. A run takes a
//! reader's job first and alone, then a job that retries alone, then up to
//! `PROFILE_IMAGES_RENDER_BATCH` of the others, so a reader waits for the run
//! in progress at most, never behind the backlog.
//!
//! The worker does not scale itself. Capacity is the number of workers on
//! the database, which whatever deploys them sets from the backlog
//! ([`FAMILIES`]: the open jobs and the age of the oldest due one). What
//! deploys them can also ask whether a worker is able to draw ([`Health`]).
//!
//! Before a job reaches the renderer the worker looks at its entity. A
//! replaced profile, pictures already stored and a profile that carries its
//! own close the job first, with no question to anyone ([`Worker::screen`]).
//! Then, with an origin (`PROFILE_IMAGES_ORIGIN_URL`), a profile the sync
//! sources hold ([`super::peers`]) is the origin's to draw, so only the
//! profiles deployed here are drawn; sources that cannot say give the job
//! back as a failed download does. Last, an avatar another entity was
//! already drawn with keeps that entity's pictures ([`Worker::judge`]). A run stores each avatar's
//! two pictures and closes its job in one transaction. An entry a shared run
//! wrote nothing for runs again alone, uncounted, whether the renderer
//! refused an avatar, ran out of time or crashed; alone, a job is retried
//! with a growing delay and then ends `failed`. Only a renderer that could
//! not start, or a worker that is stopped, gives its jobs back uncounted: no
//! avatar is to blame. A step
//! that fails for one job (a read, a store) fails that job alone.
//!
//! Several workers on one database are safe: a claim is a lease
//! (`FOR UPDATE SKIP LOCKED`), and a worker that dies gives its jobs back
//! when the lease ends. A worker that is asked to stop lets its runs finish
//! for [`WorkerSettings::STOP_GRACE`], then ends them and gives what they
//! still held back uncounted and due at once, so a restart neither waits for
//! a lease nor counts as an attempt.

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use dcl_metrics::{Descriptor, Unit};
use futures::{FutureExt, StreamExt};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::cache::{ImageCache, ImageKind, ImageSource};
use super::jobs::{self, Claimed, Closed, Take};
use super::peers::Peers;
use super::render::{Draw, Entry, Fault, Pictures};
use super::resolver::snapshot_from_content;
use crate::storage::Storage;

/// Part of every avatar hash. Raise it when the renderer's cameras, pose or
/// lighting change, so pictures of the old look are not handed to new profiles.
pub const RENDER_VERSION: u32 = 2;

/// A lease outlasts its run's time limit by this much.
const LEASE_MARGIN: Duration = Duration::from_secs(60);

/// Profiles whose sync sources are asked at the same time.
const PEER_QUESTIONS: usize = 4;

/// The longest a claim waits for the sync sources: two waves of
/// [`PEER_QUESTIONS`] at the request limit with room to spare, well inside
/// [`LEASE_MARGIN`].
const PEER_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(2500)
} else {
    Duration::from_secs(25)
};
/// How long giving the stopped run's jobs back may take before the lease is
/// left to do it.
const GIVE_BACK_LIMIT: Duration = Duration::from_secs(5);
/// What a job given back by a stopping worker carries as its last error.
const STOPPED: &str = "the worker stopped during the run";
/// Jobs of a renderer that could not start, or of a batch whose deployments
/// could not be read, are due again after this long.
const FAULT_DELAY: Duration = Duration::from_secs(60);
/// How often the worker records that it serves the database.
const SEEN_EVERY: Duration = Duration::from_secs(600);

pub const FAMILIES: &[Descriptor] = &[
    Descriptor::gauge(
        "profile_images_renderers",
        "Renderer runs in progress: 0 or 1 for one worker.",
        None,
        &[],
    ),
    Descriptor::gauge(
        "profile_images_jobs_open",
        "Profile image jobs waiting or being drawn, by priority.",
        None,
        &["priority"],
    ),
    Descriptor::gauge(
        "profile_images_jobs_oldest_due_seconds",
        "How long the oldest due profile image job has waited.",
        Some(Unit::Seconds),
        &[],
    ),
    Descriptor::counter(
        "profile_images_jobs_total",
        "Profile image jobs the worker finished, by outcome; `unsure` counts a job given back because the sync sources gave no answer, `not_asked` one the claim had no time to ask them about, so one job can count there more than once.",
        Some(Unit::Count),
        &["outcome"],
    ),
    Descriptor::counter(
        "profile_images_render_runs_total",
        "Renderer runs by result.",
        Some(Unit::Count),
        &["result"],
    ),
    Descriptor::histogram(
        "profile_images_render_run_seconds",
        "Duration of renderer runs.",
        Some(Unit::Seconds),
        &[],
        &[1., 2., 5., 10., 20., 40., 80., 160., 320.],
    ),
];

#[derive(Debug, Clone)]
pub struct WorkerSettings {
    /// The most avatars in one run.
    pub batch: usize,
    /// How long the worker waits for a message before it looks anyway: what
    /// finds retries that became due and leases that ran out.
    pub poll: Duration,
    /// Claims of a job alone before it ends `failed`.
    pub max_attempts: i32,
    /// How long the run in progress gets to finish when the worker stops.
    pub stop_grace: Duration,
    /// How long the worker claims nothing after a renderer that could not
    /// start: the trouble is the host's, and the next jobs would meet it too.
    pub fault_pause: Duration,
}

impl WorkerSettings {
    pub const POLL: Duration = Duration::from_secs(30);
    pub const MAX_ATTEMPTS: i32 = 3;
    /// Shorter than the 30 s a host commonly allows a stopping process, so
    /// the jobs of runs that did not finish are still given back.
    pub const STOP_GRACE: Duration = Duration::from_secs(20);
    pub const FAULT_PAUSE: Duration = Duration::from_secs(60);
}

/// Whether a worker can draw, for its readiness probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    /// The loop has not reached the database yet.
    Starting,
    Ready,
    /// The loop's last statement on the job table failed.
    DatabaseUnreachable,
    /// The last renderer could not start (no binary, no graphics device):
    /// the worker claims nothing for a while and tries again.
    RendererCannotStart,
}

impl Readiness {
    pub fn is_ready(self) -> bool {
        self == Self::Ready
    }

    /// What the probe answers.
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::DatabaseUnreachable => "the database is unreachable",
            Self::RendererCannotStart => "the avatar renderer cannot start",
        }
    }
}

/// What a worker's loop last learnt about its database and its renderer.
/// The process's readiness route reads it; it is made before the worker so
/// the route can answer while the worker is still starting.
#[derive(Debug, Default)]
pub struct Health {
    /// 0 not known yet, 1 reached, 2 failed.
    database: AtomicU8,
    renderer_failed: AtomicBool,
}

impl Health {
    pub fn readiness(&self) -> Readiness {
        match self.database.load(Ordering::Relaxed) {
            0 => Readiness::Starting,
            1 if self.renderer_failed.load(Ordering::Relaxed) => Readiness::RendererCannotStart,
            1 => Readiness::Ready,
            _ => Readiness::DatabaseUnreachable,
        }
    }

    /// The loop's last statement on the job table went through, or did not.
    pub fn database(&self, reached: bool) {
        self.database
            .store(if reached { 1 } else { 2 }, Ordering::Relaxed);
    }

    /// The last run's renderer started, or could not.
    pub fn renderer(&self, started: bool) {
        self.renderer_failed.store(!started, Ordering::Relaxed);
    }
}

/// What the deployment and the stores say about a claimed entity.
#[derive(Debug, sqlx::FromRow)]
struct Seen {
    entity_id: String,
    entity_type: String,
    replaced: bool,
    avatar: Option<sqlx::types::Json<Value>>,
    file_keys: Vec<String>,
}

enum Verdict {
    /// Nothing to draw.
    Close(Closed),
    /// A profile the sync sources hold: the origin's to draw. Closed
    /// `skipped`, counted as `origin`.
    Origin,
    /// The sync sources could not say whether they hold it: given back as
    /// after a failed download.
    Unsure(String),
    /// Not asked before the claim's wait for the sources ran out: given back
    /// uncounted, to be asked with the next claim.
    NotAsked,
    /// The pictures were taken from another entity and the job is closed.
    Kept,
    Draw {
        avatar: Value,
        hash: String,
    },
}

pub struct Worker {
    pool: PgPool,
    storage: Arc<Storage>,
    cache: ImageCache,
    renderer: Arc<dyn Draw>,
    settings: WorkerSettings,
    /// The claim token and the jobs of the run in progress: what a stopping
    /// worker gives back.
    holding: Mutex<Option<(uuid::Uuid, Vec<String>)>>,
    health: Arc<Health>,
    /// With an origin: the sync sources, whose profiles the origin draws.
    peers: Option<Peers>,
}

impl Worker {
    pub fn new(
        pool: PgPool,
        storage: Arc<Storage>,
        cache: ImageCache,
        renderer: Arc<dyn Draw>,
        settings: WorkerSettings,
    ) -> Self {
        Self {
            pool,
            storage,
            cache,
            renderer,
            settings: WorkerSettings {
                batch: settings.batch.max(1),
                ..settings
            },
            holding: Mutex::new(None),
            health: Arc::default(),
            peers: None,
        }
    }

    /// The worker leaving to the origin every profile `peers` hold: for a
    /// node with an origin, so that only the profiles deployed here are drawn.
    #[must_use]
    pub fn with_peers(mut self, peers: Peers) -> Self {
        self.peers = Some(peers);
        self
    }

    /// The worker reporting into `health`, which a readiness route already
    /// reads.
    #[must_use]
    pub fn with_health(mut self, health: Arc<Health>) -> Self {
        self.health = health;
        self
    }

    pub fn health(&self) -> Arc<Health> {
        self.health.clone()
    }

    /// Draws until `cancel` fires, then gives the run in progress the
    /// settings' `stop_grace` to finish, ends it if it did not and gives its
    /// jobs back uncounted.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut listener: Option<PgListener> = None;
        // The run in progress: never more than one.
        let mut runs: JoinSet<Option<Fault>> = JoinSet::new();
        let mut reported: Option<Instant> = None;
        let mut seen: Option<Instant> = None;
        let mut paused: Option<Instant> = None;
        loop {
            if listener.is_none() {
                listener = self.listen().await;
            }
            // What turns the deployments' jobs on: a worker serves this database.
            if seen.is_none_or(|at| at.elapsed() >= SEEN_EVERY) {
                match jobs::worker_seen(&self.pool).await {
                    Ok(()) => {
                        seen = Some(Instant::now());
                        self.health.database(true);
                    }
                    Err(e) => {
                        self.health.database(false);
                        tracing::warn!(error = %e, "recording the profile image worker failed")
                    }
                }
            }
            // Asked to stop while this pass waited on the database: no new
            // claim, no new renderer.
            if cancel.is_cancelled() {
                break;
            }
            if paused.is_some_and(|until| Instant::now() >= until) {
                paused = None;
            }
            if paused.is_none()
                && let Err(e) = self.fill(&mut runs).await
            {
                tracing::warn!(error = %e, "claiming profile image jobs failed");
            }
            self.report(runs.len(), &mut reported).await;
            let wait = paused.map_or(self.settings.poll, |until| {
                until
                    .saturating_duration_since(Instant::now())
                    .min(self.settings.poll)
            });
            tokio::select! {
                // The stop first: a run that ended at the same moment must
                // not send the loop round to claim again.
                biased;
                () = cancel.cancelled() => break,
                Some(ended) = runs.join_next(), if !runs.is_empty() => {
                    match ended {
                        Ok(Some(Fault::NotStarted)) => {
                            paused = Some(Instant::now() + self.settings.fault_pause);
                            tracing::warn!(
                                pause_seconds = self.settings.fault_pause.as_secs(),
                                "the avatar renderer could not start; no job is claimed for a while"
                            );
                        }
                        Ok(_) => {}
                        Err(e) => tracing::error!(error = %e, "a profile image run panicked"),
                    }
                }
                message = next_message(&mut listener) => {
                    if let Err(e) = message {
                        tracing::warn!(error = %e, "the profile image jobs subscription ended; polling until it is back");
                        listener = None;
                    }
                }
                () = tokio::time::sleep(wait) => {}
            }
        }
        let finished = tokio::time::timeout(self.settings.stop_grace, async {
            while runs.join_next().await.is_some() {}
        })
        .await;
        if finished.is_err() {
            // Ends the run and, with it, its renderer: after this nothing of
            // this worker touches the jobs.
            runs.shutdown().await;
            let jobs = self.give_back_held().await;
            tracing::warn!(
                jobs,
                "the renderer run was stopped with the worker; its jobs are queued again, uncounted"
            );
        }
    }

    /// Gives back, uncounted and due at once, the jobs of the run a stopping
    /// worker ended: the next worker neither waits for their lease nor finds
    /// a claim counted that had no outcome. A job the run had already
    /// closed, or that another worker took, is not under its claim any more
    /// and stays as it is. Answers how many jobs went back; one that could
    /// not, or a give-back that outlasts [`GIVE_BACK_LIMIT`], returns when
    /// its lease ends.
    async fn give_back_held(&self) -> u64 {
        let Some((claim, entities)) = self.holding.lock().take() else {
            return 0;
        };
        let back = jobs::put_back(
            &self.pool,
            &entities,
            claim,
            false,
            Duration::ZERO,
            STOPPED,
            jobs::now(),
        );
        match tokio::time::timeout(GIVE_BACK_LIMIT, back).await {
            Ok(Ok(jobs)) => jobs,
            Ok(Err(e)) => {
                tracing::warn!(jobs = entities.len(), error = %e, "giving the stopped run's profile image jobs back failed; they return when their lease ends");
                0
            }
            Err(_) => {
                tracing::warn!(
                    jobs = entities.len(),
                    "giving the stopped run's profile image jobs back took too long; those not given back return when their lease ends"
                );
                0
            }
        }
    }

    /// A session subscribed to the jobs channel, or `None`: the worker then
    /// finds jobs by its poll alone (a pooler in transaction mode has no
    /// session to subscribe on).
    async fn listen(&self) -> Option<PgListener> {
        let mut listener = PgListener::connect_with(&self.pool)
            .await
            .inspect_err(|e| tracing::warn!(error = %e, "subscribing to profile image jobs failed"))
            .ok()?;
        listener
            .listen(jobs::CHANNEL)
            .await
            .inspect_err(|e| tracing::warn!(error = %e, "subscribing to profile image jobs failed"))
            .ok()?;
        Some(listener)
    }

    /// Starts a run when none is in progress and a job is due: a reader's
    /// job first and alone, then a job that retries alone (it has waited
    /// once already, and behind a long backfill it would wait until
    /// retention drops it), then up to a batch of the others.
    async fn fill(self: &Arc<Self>, runs: &mut JoinSet<Option<Fault>>) -> Result<(), sqlx::Error> {
        if !runs.is_empty() {
            return Ok(());
        }
        let mut claimed = self.claim(Take::Reader, 1).await?;
        if claimed.is_empty() {
            claimed = self.claim(Take::Alone, 1).await?;
        }
        if claimed.is_empty() {
            claimed = self.claim(Take::Shared, self.settings.batch).await?;
        }
        if !claimed.is_empty() {
            let worker = self.clone();
            runs.spawn(async move { worker.run_batch(claimed).await });
        }
        Ok(())
    }

    async fn claim(&self, take: Take, limit: usize) -> Result<Vec<Claimed>, sqlx::Error> {
        let lease = self.renderer.time_limit(limit) + LEASE_MARGIN;
        let claimed = jobs::claim(
            &self.pool,
            jobs::now(),
            lease,
            take,
            i64::try_from(limit).unwrap_or(i64::MAX),
        )
        .await;
        self.health.database(claimed.is_ok());
        claimed
    }

    /// Works one claim off; answers how the renderer failed, if it did.
    /// While it does, the claim's jobs are noted as held; a run that is ended
    /// from outside leaves the note for [`Worker::give_back_held`]. A run
    /// that panics takes its note with it: its claim stays counted and its
    /// jobs wait for their lease, so a job that panics its run every time
    /// ends `failed` and is not given back for ever.
    async fn run_batch(&self, claimed: Vec<Claimed>) -> Option<Fault> {
        let claim = claimed.first().map(|job| job.claim)?;
        let ids: Vec<String> = claimed.iter().map(|c| c.entity_id.clone()).collect();
        *self.holding.lock() = Some((claim, ids.clone()));
        let outcome = AssertUnwindSafe(self.work_off(claimed, claim, ids))
            .catch_unwind()
            .await;
        *self.holding.lock() = None;
        match outcome {
            Ok(fault) => fault,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Every job of the claim ends closed, given back or failed here, each on
    /// its own: what goes wrong for one does not hold the others.
    async fn work_off(
        &self,
        claimed: Vec<Claimed>,
        claim: uuid::Uuid,
        ids: Vec<String>,
    ) -> Option<Fault> {
        let seen = match self.look(&ids).await {
            Ok(seen) => seen,
            Err(e) => {
                // The database, not an avatar: nothing is counted.
                let error = format!("reading the deployments failed: {e}");
                self.give_back(&ids, claim, false, FAULT_DELAY, &error)
                    .await;
                return None;
            }
        };
        // The checks that need no source first, so the sources are asked
        // only about the profiles that could reach the renderer.
        let mut screened = HashMap::new();
        for job in &claimed {
            if job.attempts <= self.settings.max_attempts {
                let verdict = self.screen(&job.entity_id, seen.get(&job.entity_id)).await;
                screened.insert(job.entity_id.clone(), verdict);
            }
        }
        let asked = claimed
            .iter()
            .filter(|job| matches!(screened.get(&job.entity_id), Some(Ok(None))))
            .map(|job| job.entity_id.clone())
            .collect();
        let held = self.ask_peers(asked).await;
        let mut entries = Vec::new();
        let mut hashes = HashMap::new();
        for job in &claimed {
            // Claimed again and again with no outcome (a worker died holding
            // it each time): one more try could be the next death.
            if job.attempts > self.settings.max_attempts {
                self.failed(
                    &job.entity_id,
                    claim,
                    "claimed repeatedly without an outcome",
                )
                .await;
                continue;
            }
            let verdict = match screened.remove(&job.entity_id) {
                Some(Ok(Some(verdict))) => Ok(verdict),
                Some(Err(e)) => Err(e),
                _ => {
                    self.judge(job, seen.get(&job.entity_id), held.get(&job.entity_id))
                        .await
                }
            };
            match verdict {
                Ok(Verdict::Close(closed)) => {
                    self.close_as(&job.entity_id, claim, closed, closed.label())
                        .await
                }
                Ok(Verdict::Origin) => {
                    self.close_as(&job.entity_id, claim, Closed::Skipped, "origin")
                        .await
                }
                Ok(Verdict::Unsure(error)) => {
                    tracing::warn!(entity = %job.entity_id, error, "the sync sources could not say whether they hold a profile");
                    let entity = std::slice::from_ref(&job.entity_id);
                    // Counted once: as gone back, or as failed when it has
                    // gone back too often.
                    if self.wait_for_downloads(entity, claim, &error).await > 0 {
                        finished("unsure");
                    }
                }
                Ok(Verdict::NotAsked) => {
                    finished("not_asked");
                    self.give_back(
                        std::slice::from_ref(&job.entity_id),
                        claim,
                        false,
                        Duration::ZERO,
                        "the sync sources were not asked before the claim's wait ran out",
                    )
                    .await;
                }
                Ok(Verdict::Kept) => finished(Closed::Reused.label()),
                Ok(Verdict::Draw { avatar, hash }) => {
                    hashes.insert(job.entity_id.clone(), hash);
                    entries.push(Entry {
                        entity: job.entity_id.clone(),
                        avatar,
                    });
                }
                Err(e) => {
                    self.failed(
                        &job.entity_id,
                        claim,
                        &format!("looking at the profile failed: {e}"),
                    )
                    .await;
                }
            }
        }
        if entries.is_empty() {
            return None;
        }

        let shared = entries.len() > 1;
        let started = Instant::now();
        let run = self.renderer.draw(entries.clone()).await;
        // Whether the renderer starts, as the last run that reached it
        // shows: a claim closed without a draw says nothing about it.
        self.health.renderer(run.fault != Some(Fault::NotStarted));
        dcl_metrics::histogram!("profile_images_render_run_seconds")
            .record(started.elapsed().as_secs_f64());
        let result = match run.fault {
            Some(Fault::NotStarted) => "not_started",
            Some(Fault::Crashed) => "crashed",
            Some(Fault::DownloadFailed) => "download_failed",
            None if run.pictures.len() == entries.len() => "complete",
            None if run.pictures.is_empty() => "nothing",
            None => "partial",
        };
        dcl_metrics::counter!("profile_images_render_runs_total", "result" => result).increment(1);

        let mut missing = Vec::new();
        for entry in &entries {
            let Some(pictures) = run.pictures.get(&entry.entity) else {
                missing.push(entry.entity.clone());
                continue;
            };
            let hash = hashes.get(&entry.entity).map(String::as_str);
            match self
                .keep(&entry.entity, claim, pictures, Closed::Done, hash)
                .await
            {
                Ok(()) => finished(Closed::Done.label()),
                Err(e) => {
                    self.failed(
                        &entry.entity,
                        claim,
                        &format!("storing the pictures failed: {e}"),
                    )
                    .await;
                }
            }
        }
        if !missing.is_empty() {
            let error = run
                .error
                .as_deref()
                .unwrap_or("the renderer wrote no pictures");
            tracing::warn!(
                jobs = missing.len(),
                shared,
                fault = ?run.fault,
                error,
                "avatars were not drawn"
            );
            if run.fault == Some(Fault::NotStarted) {
                // No renderer ran: no avatar is to blame and none is counted.
                self.give_back(&missing, claim, false, FAULT_DELAY, error)
                    .await;
            } else if run.fault == Some(Fault::DownloadFailed) {
                // A file could not be downloaded: no avatar is to blame, so
                // nothing is counted until that has happened too often.
                self.wait_for_downloads(&missing, claim, error).await;
            } else if shared {
                // The run failed, not necessarily each avatar: each runs
                // again alone, where a failure is its own and is counted.
                self.give_back(&missing, claim, true, Duration::ZERO, error)
                    .await;
            } else {
                for entity in &missing {
                    self.failed(entity, claim, error).await;
                }
            }
        }
        run.fault
    }

    async fn close(&self, entity: &str, claim: uuid::Uuid, closed: Closed) -> anyhow::Result<()> {
        let mut conn = self.pool.acquire().await?;
        if !jobs::close(&mut conn, entity, claim, closed, None, jobs::now()).await? {
            tracing::debug!(entity, "a profile image job was taken by another worker");
        }
        Ok(())
    }

    /// Closes a job without a render and counts it as `outcome`.
    async fn close_as(
        &self,
        entity: &str,
        claim: uuid::Uuid,
        closed: Closed,
        outcome: &'static str,
    ) {
        match self.close(entity, claim, closed).await {
            Ok(()) => finished(outcome),
            Err(e) => {
                self.failed(entity, claim, &format!("closing failed: {e}"))
                    .await
            }
        }
    }

    /// Counts the attempt: the job waits for its retry alone or ends `failed`.
    async fn failed(&self, entity: &str, claim: uuid::Uuid, error: &str) {
        tracing::warn!(entity, error, "a profile image job failed");
        finished("retry_or_failed");
        if let Err(e) = jobs::fail(
            &self.pool,
            &[entity.to_string()],
            claim,
            self.settings.max_attempts,
            error,
            jobs::now(),
        )
        .await
        {
            tracing::warn!(entity, error = %e, "recording a failed profile image job failed; it returns when its lease ends");
        }
    }

    /// Gives back the jobs of a run that ended on a failed download, or whose
    /// sync sources could not be asked, to run later and alone; one that has
    /// waited so too often is counted instead. Answers how many went back.
    async fn wait_for_downloads(
        &self,
        entities: &[String],
        claim: uuid::Uuid,
        error: &str,
    ) -> usize {
        let back = match jobs::retry_download(&self.pool, entities, claim, error, jobs::now()).await
        {
            Ok(back) => back,
            Err(e) => {
                tracing::warn!(jobs = entities.len(), error = %e, "giving profile image jobs back failed; they return when their lease ends");
                return 0;
            }
        };
        for entity in entities.iter().filter(|entity| !back.contains(entity)) {
            self.failed(entity, claim, error).await;
        }
        entities.len()
            - entities
                .iter()
                .filter(|entity| !back.contains(entity))
                .count()
    }

    /// Gives jobs back uncounted.
    async fn give_back(
        &self,
        entities: &[String],
        claim: uuid::Uuid,
        alone: bool,
        delay: Duration,
        error: &str,
    ) {
        let back = jobs::put_back(
            &self.pool,
            entities,
            claim,
            alone,
            delay,
            error,
            jobs::now(),
        );
        if let Err(e) = back.await {
            tracing::warn!(jobs = entities.len(), error = %e, "giving profile image jobs back failed; they return when their lease ends");
        }
    }

    /// What this node holds of each claimed entity: one probe of
    /// `deployments_entity_id_key` per entity and its handful of files.
    async fn look(&self, ids: &[String]) -> Result<HashMap<String, Seen>, sqlx::Error> {
        let rows: Vec<Seen> = sqlx::query_as(
            "SELECT d.entity_id, d.entity_type, d.deleter_deployment IS NOT NULL AS replaced, \
                    (d.entity_metadata -> 'v' -> 'avatars' -> 0 -> 'avatar') AS avatar, \
                    ARRAY(SELECT lower(cf.key) FROM content.content_files cf \
                          WHERE cf.deployment = d.id) AS file_keys \
             FROM content.deployments d WHERE d.entity_id = ANY($1)",
        )
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|s| (s.entity_id.clone(), s)).collect())
    }

    /// With peers, what the sync sources say of `asked`, the claimed profiles
    /// that passed [`Self::screen`]. [`PEER_QUESTIONS`] profiles at a time,
    /// each asking every source at once, so a backfill sends the sources a
    /// bounded load; and for [`PEER_WAIT`] at most, so sources that do not
    /// answer cannot spend the lease's margin before the renderer starts. A
    /// profile not asked by then goes back uncounted.
    async fn ask_peers(&self, asked: Vec<String>) -> HashMap<String, Result<bool, String>> {
        let Some(peers) = &self.peers else {
            return HashMap::new();
        };
        let deadline = tokio::time::Instant::now() + PEER_WAIT;
        let mut answers = futures::stream::iter(asked)
            .map(|entity| {
                let peers = peers.clone();
                async move {
                    let answer = peers.hold(&entity).await;
                    (entity, answer)
                }
            })
            .buffer_unordered(PEER_QUESTIONS);
        let mut held = HashMap::new();
        while let Ok(Some((entity, answer))) =
            tokio::time::timeout_at(deadline, answers.next()).await
        {
            held.insert(entity, answer);
        }
        held
    }

    /// What closes `entity` without the sync sources, in this order: no
    /// profile here or a replaced one nobody waits for (superseded); withheld,
    /// pictures already stored, the profile's own snapshot files, no avatar
    /// (skipped). `None`: it goes on to [`Self::judge`].
    async fn screen(&self, entity: &str, seen: Option<&Seen>) -> anyhow::Result<Option<Verdict>> {
        let close = |closed| Ok(Some(Verdict::Close(closed)));
        let Some(seen) = seen.filter(|s| s.entity_type == "profile") else {
            return close(Closed::Superseded);
        };
        if seen.replaced {
            return close(Closed::Superseded);
        }
        if self.storage.withholds(entity) {
            return close(Closed::Skipped);
        }
        // Stored means readable, as a reader needs them: a row whose blob
        // cannot be read is drawn again.
        if self.cache.get(entity, ImageKind::Face).await.is_some()
            && self.cache.get(entity, ImageKind::Body).await.is_some()
        {
            return close(Closed::Skipped);
        }
        let carries = |kind: ImageKind| seen.file_keys.iter().any(|key| key == kind.content_key());
        if carries(ImageKind::Face)
            && carries(ImageKind::Body)
            && snapshot_from_content(&self.pool, &self.storage, entity, ImageKind::Face)
                .await?
                .is_some()
            && snapshot_from_content(&self.pool, &self.storage, entity, ImageKind::Body)
                .await?
                .is_some()
        {
            return close(Closed::Skipped);
        }
        if !seen.avatar.as_ref().is_some_and(|a| a.0.is_object()) {
            return close(Closed::Skipped);
        }
        Ok(None)
    }

    /// Whether `job`, past [`Self::screen`], needs the renderer: with an
    /// origin, a profile the sync sources hold (the origin's, as `held`
    /// says); an avatar another entity was drawn with (its pictures are kept
    /// for this one); otherwise the avatar to draw.
    async fn judge(
        &self,
        job: &Claimed,
        seen: Option<&Seen>,
        held: Option<&Result<bool, String>>,
    ) -> anyhow::Result<Verdict> {
        let entity = job.entity_id.as_str();
        let Some(avatar) = seen
            .and_then(|s| s.avatar.as_ref())
            .map(|a| &a.0)
            .filter(|a| a.is_object())
        else {
            return Ok(Verdict::Close(Closed::Skipped));
        };
        // Before the reuse below too: a profile the origin draws takes no
        // picture drawn here.
        if self.peers.is_some() {
            match held {
                Some(Ok(true)) => return Ok(Verdict::Origin),
                Some(Ok(false)) => {}
                Some(Err(e)) => {
                    return Ok(Verdict::Unsure(format!(
                        "asking the sync sources failed: {e}"
                    )));
                }
                // Jobs past their attempts are failed before `judge`, so
                // this is one the claim's wait left out.
                None => return Ok(Verdict::NotAsked),
            }
        }
        let hash = avatar_hash(avatar);
        for other in jobs::drawn_with(&self.pool, &hash, entity).await? {
            let (body, face) = tokio::join!(
                self.cache.get(&other, ImageKind::Body),
                self.cache.get(&other, ImageKind::Face)
            );
            if let (Some(body), Some(face)) = (body, face) {
                self.keep(
                    entity,
                    job.claim,
                    &Pictures { body, face },
                    Closed::Reused,
                    Some(&hash),
                )
                .await?;
                return Ok(Verdict::Kept);
            }
        }
        Ok(Verdict::Draw {
            avatar: avatar.clone(),
            hash,
        })
    }

    /// Stores both pictures and closes the job in one transaction.
    async fn keep(
        &self,
        entity: &str,
        claim: uuid::Uuid,
        pictures: &Pictures,
        closed: Closed,
        hash: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut tx = self.pool.begin().await?;
        for (kind, data) in [
            (ImageKind::Body, &pictures.body),
            (ImageKind::Face, &pictures.face),
        ] {
            self.cache
                .put_on(&mut tx, entity, kind, ImageSource::Render, data)
                .await?;
        }
        // The pictures are kept even when another worker has taken the job
        // since: they are this entity's either way.
        if !jobs::close(&mut tx, entity, claim, closed, hash, jobs::now()).await? {
            tracing::debug!(entity, "a profile image job was taken by another worker");
        }
        tx.commit().await?;
        self.cache.note_written(crate::shared::casts::len_u64(
            pictures.body.len() + pictures.face.len(),
        ));
        Ok(())
    }

    /// The gauges: the run in progress on every pass, the backlog once per
    /// poll interval (it counts the open jobs).
    async fn report(&self, running: usize, reported: &mut Option<Instant>) {
        dcl_metrics::gauge!("profile_images_renderers").set(crate::casts::approx_len_f64(running));
        if reported.is_some_and(|at| at.elapsed() < self.settings.poll) {
            return;
        }
        *reported = Some(Instant::now());
        match jobs::backlog(&self.pool, jobs::now()).await {
            Ok((open, oldest)) => {
                for (priority, count) in ["reader", "deployment", "backfill"].into_iter().zip(open)
                {
                    dcl_metrics::gauge!("profile_images_jobs_open", "priority" => priority)
                        .set(crate::casts::approx_f64(count));
                }
                dcl_metrics::gauge!("profile_images_jobs_oldest_due_seconds").set(oldest);
            }
            Err(e) => tracing::warn!(error = %e, "reading the profile image backlog failed"),
        }
    }
}

fn finished(outcome: &'static str) {
    dcl_metrics::counter!("profile_images_jobs_total", "outcome" => outcome).increment(1);
}

/// The next message of the subscription; never, without one.
async fn next_message(listener: &mut Option<PgListener>) -> Result<(), sqlx::Error> {
    match listener {
        Some(listener) => listener.recv().await.map(|_| ()),
        None => std::future::pending().await,
    }
}

/// What two avatars must share to look the same in their pictures: the body
/// shape, the wearables, what is forced to render and the eye, hair and skin
/// colours (to four decimals), with [`RENDER_VERSION`]. Names, emotes and the
/// order of wearables do not change a picture. A wearable is named by its
/// URN, not by its content: one redeployed under the same URN keeps the
/// pictures drawn with its old content until the picture budget drops them.
pub fn avatar_hash(avatar: &Value) -> String {
    fn lower(v: Option<&Value>) -> String {
        v.and_then(Value::as_str).unwrap_or_default().to_lowercase()
    }
    fn list(v: Option<&Value>) -> String {
        let mut items: Vec<String> = v
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|i| lower(Some(i))).collect())
            .unwrap_or_default();
        items.sort();
        items.join(",")
    }
    // A colour the avatar does not carry is drawn with the renderer's own
    // default, which is not black: it hashes as missing, never as 0,0,0.
    fn colour(v: Option<&Value>) -> String {
        let Some(colour) = v.and_then(|v| v.get("color")) else {
            return "-".to_string();
        };
        ["r", "g", "b"]
            .iter()
            .map(|c| match colour.get(*c).and_then(Value::as_f64) {
                Some(x) => format!("{x:.4}"),
                None => "-".to_string(),
            })
            .collect::<Vec<_>>()
            .join(",")
    }
    let canonical = format!(
        "v{RENDER_VERSION}|{}|{}|{}|{}|{}|{}",
        lower(avatar.get("bodyShape")),
        list(avatar.get("wearables")),
        list(avatar.get("forceRender")),
        colour(avatar.get("eyes")),
        colour(avatar.get("hair")),
        colour(avatar.get("skin")),
    );
    crate::auth::hash::hash_bytes_v1(canonical.as_bytes())
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "tests"
)]
pub(super) mod tests;

// `#[cfg(test)]` stands directly above the module so the spawn guard
// (`shared::routing::guard`) reads the file as test code.
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_precision_loss,
    reason = "a hand-run benchmark"
)]
#[cfg(test)]
mod bench;
