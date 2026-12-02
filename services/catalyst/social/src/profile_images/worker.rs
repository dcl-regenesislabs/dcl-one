//! `catalyst profile-images`: draws the pictures the profile image jobs ask
//! for ([`super::jobs`]) and stores them where `/profile-images` reads them.
//!
//! One loop claims jobs and starts renderer runs, and the number of renderer
//! processes follows the backlog: a run starts while a job is due and a slot
//! is free, and ends when its avatars are drawn, so an idle worker runs no
//! renderer. `PROFILE_IMAGES_RENDER_MAX_CONCURRENT` is the ceiling. Avatars in
//! one renderer process are drawn one after another while processes run side
//! by side, so the due jobs are spread evenly over the free slots, at most
//! `PROFILE_IMAGES_RENDER_BATCH` to a run. A reader's job always runs alone
//! and before anything else, on whichever slot is free, and with a ceiling of
//! two or more one slot takes nothing but readers' jobs, so a reader never
//! waits behind a batch.
//!
//! Before a job reaches the renderer the worker looks at its entity
//! ([`Worker::judge`]): a replaced profile, pictures already stored, a
//! profile that carries its own and an avatar another entity was already
//! drawn with all close the job without a render. A run stores each avatar's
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
use std::time::{Duration, Instant};

use dcl_metrics::{Descriptor, Unit};
use futures::FutureExt;
use futures::stream::{FuturesUnordered, StreamExt};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio::task::{Id, JoinSet};
use tokio_util::sync::CancellationToken;

use super::cache::{ImageCache, ImageKind, ImageSource};
use super::jobs::{self, Claimed, Closed, Take};
use super::render::{Draw, Entry, Fault, Pictures};
use super::resolver::snapshot_from_content;
use crate::storage::Storage;

/// Part of every avatar hash. Raise it when the renderer's cameras, pose or
/// lighting change, so pictures of the old look are not handed to new profiles.
pub const RENDER_VERSION: u32 = 2;

/// A lease outlasts its run's time limit by this much.
const LEASE_MARGIN: Duration = Duration::from_secs(60);
/// How long giving the stopped runs' jobs back may take, all runs together,
/// before the leases are left to do it.
const GIVE_BACK_LIMIT: Duration = Duration::from_secs(5);
/// What a job given back by a stopping worker carries as its last error.
const STOPPED: &str = "the worker stopped during the run";
/// How long the ceiling stays lowered after a renderer could not run.
const LOWERED_FOR: Duration = Duration::from_secs(600);
/// Jobs of a renderer that could not start, or of a batch whose deployments
/// could not be read, are due again after this long.
const FAULT_DELAY: Duration = Duration::from_secs(60);
/// How often the worker records that it serves the database.
const SEEN_EVERY: Duration = Duration::from_secs(600);

pub const FAMILIES: &[Descriptor] = &[
    Descriptor::gauge(
        "profile_images_renderers",
        "Renderer runs in progress by slot.",
        None,
        &["slot"],
    ),
    Descriptor::gauge(
        "profile_images_render_ceiling",
        "The most renderer runs the worker starts at once right now.",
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
        "Profile image jobs the worker finished, by outcome.",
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
    /// The most renderer runs at once.
    pub ceiling: usize,
    /// The most avatars in one run.
    pub batch: usize,
    /// How long the worker waits for a message before it looks anyway: what
    /// finds retries that became due and leases that ran out.
    pub poll: Duration,
    /// Claims of a job alone before it ends `failed`.
    pub max_attempts: i32,
    /// How long running renderers get to finish when the worker stops.
    pub stop_grace: Duration,
}

impl WorkerSettings {
    pub const POLL: Duration = Duration::from_secs(30);
    pub const MAX_ATTEMPTS: i32 = 3;
    /// Shorter than the 30 s a host commonly allows a stopping process, so
    /// the jobs of runs that did not finish are still given back.
    pub const STOP_GRACE: Duration = Duration::from_secs(20);
}

/// What a run's slot takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// One reader's job, alone.
    Reader,
    /// A batch of any jobs.
    Shared,
}

impl Slot {
    fn label(self) -> &'static str {
        match self {
            Self::Reader => "reader",
            Self::Shared => "shared",
        }
    }
}

/// The ceiling in effect: the configured one, or fewer for a while after a
/// renderer could not run, so a host out of memory is not asked for more.
#[derive(Debug)]
struct Ceiling {
    configured: usize,
    lowered: Option<(usize, Instant)>,
}

impl Ceiling {
    fn new(configured: usize) -> Self {
        Self {
            configured: configured.max(1),
            lowered: None,
        }
    }

    fn now(&mut self) -> usize {
        match self.lowered {
            Some((limit, until)) if Instant::now() < until => limit,
            _ => {
                self.lowered = None;
                self.configured
            }
        }
    }

    /// A renderer could not run while `still_running` others were up. A
    /// second fault while lowered can lower further but does not extend the
    /// time, so an avatar that keeps crashing the renderer cannot hold the
    /// ceiling down.
    fn lower(&mut self, still_running: usize) {
        // Not below two where two are allowed: the readers' slot stays.
        let limit = still_running.clamp(self.configured.min(2), self.configured);
        self.lowered = Some(match self.lowered {
            Some((current, until)) if Instant::now() < until => (current.min(limit), until),
            _ => (limit, Instant::now() + LOWERED_FOR),
        });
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
    /// The jobs of each run in progress, by claim token: what a stopping
    /// worker gives back.
    holding: Mutex<HashMap<uuid::Uuid, Vec<String>>>,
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
                ceiling: settings.ceiling.max(1),
                batch: settings.batch.max(1),
                ..settings
            },
            holding: Mutex::new(HashMap::new()),
        }
    }

    /// Draws until `cancel` fires, then gives running renderers the
    /// settings' `stop_grace` to finish, ends those that did not and gives
    /// their jobs back uncounted.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut listener: Option<PgListener> = None;
        let mut runs: JoinSet<bool> = JoinSet::new();
        let mut slots: HashMap<Id, Slot> = HashMap::new();
        let mut ceiling = Ceiling::new(self.settings.ceiling);
        let mut reported: Option<Instant> = None;
        let mut seen: Option<Instant> = None;
        loop {
            if listener.is_none() {
                listener = self.listen().await;
            }
            // What turns the deployments' jobs on: a worker serves this database.
            if seen.is_none_or(|at| at.elapsed() >= SEEN_EVERY) {
                match jobs::worker_seen(&self.pool).await {
                    Ok(()) => seen = Some(Instant::now()),
                    Err(e) => {
                        tracing::warn!(error = %e, "recording the profile image worker failed")
                    }
                }
            }
            // Asked to stop while this pass waited on the database: no new
            // claim, no new renderer.
            if cancel.is_cancelled() {
                break;
            }
            let limit = ceiling.now();
            if let Err(e) = self.fill(&mut runs, &mut slots, limit).await {
                tracing::warn!(error = %e, "claiming profile image jobs failed");
            }
            self.report(&slots, limit, &mut reported).await;
            tokio::select! {
                // The stop first: a run that ended at the same moment must
                // not send the loop round to claim again.
                biased;
                () = cancel.cancelled() => break,
                Some(ended) = runs.join_next_with_id(), if !runs.is_empty() => {
                    let (id, fault) = match ended {
                        Ok((id, fault)) => (id, fault),
                        Err(e) => {
                            tracing::error!(error = %e, "a profile image run panicked");
                            (e.id(), false)
                        }
                    };
                    slots.remove(&id);
                    if fault {
                        ceiling.lower(slots.len());
                        tracing::warn!(
                            ceiling = ceiling.now(),
                            "the avatar renderer could not run or crashed; fewer are started for a while"
                        );
                    }
                }
                message = next_message(&mut listener) => {
                    if let Err(e) = message {
                        tracing::warn!(error = %e, "the profile image jobs subscription ended; polling until it is back");
                        listener = None;
                    }
                }
                () = tokio::time::sleep(self.settings.poll) => {}
            }
        }
        let finished = tokio::time::timeout(self.settings.stop_grace, async {
            while runs.join_next().await.is_some() {}
        })
        .await;
        if finished.is_err() {
            let stopped = runs.len();
            // Ends each run and, with it, its renderer: after this nothing
            // of this worker touches the jobs.
            runs.shutdown().await;
            let jobs = self.give_back_held().await;
            tracing::warn!(
                runs = stopped,
                jobs,
                "renderer runs were stopped with the worker; their jobs are queued again, uncounted"
            );
        }
    }

    /// Gives back, uncounted and due at once, the jobs of the runs a stopping
    /// worker ended: the next worker neither waits for their leases nor finds
    /// a claim counted that had no outcome. A job such a run had already
    /// closed, or that another worker took, is not under its claim any more
    /// and stays as it is. The runs go back side by side within
    /// [`GIVE_BACK_LIMIT`] in all, so the stop takes the grace and that
    /// limit at most. Answers how many jobs went back; one that could not
    /// returns when its lease ends.
    async fn give_back_held(&self) -> u64 {
        let held: Vec<(uuid::Uuid, Vec<String>)> = self.holding.lock().drain().collect();
        let now = jobs::now();
        let mut backs: FuturesUnordered<_> = held
            .iter()
            .map(|(claim, entities)| async move {
                let back = jobs::put_back(
                    &self.pool,
                    entities,
                    *claim,
                    false,
                    Duration::ZERO,
                    STOPPED,
                    now,
                );
                (entities.len(), back.await)
            })
            .collect();
        let limit = tokio::time::sleep(GIVE_BACK_LIMIT);
        tokio::pin!(limit);
        let mut given = 0;
        loop {
            tokio::select! {
                biased;
                back = backs.next() => match back {
                    None => break,
                    Some((_, Ok(jobs))) => given += jobs,
                    Some((jobs, Err(e))) => {
                        tracing::warn!(jobs, error = %e, "giving a stopped run's profile image jobs back failed; they return when their lease ends");
                    }
                },
                () = &mut limit => {
                    tracing::warn!(
                        runs = backs.len(),
                        "giving the stopped runs' profile image jobs back took too long; those not given back yet return when their leases end"
                    );
                    break;
                }
            }
        }
        given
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

    /// Starts runs while a job is due and a slot is free.
    async fn fill(
        self: &Arc<Self>,
        runs: &mut JoinSet<bool>,
        slots: &mut HashMap<Id, Slot>,
        limit: usize,
    ) -> Result<(), sqlx::Error> {
        let readers = slots.values().filter(|s| **s == Slot::Reader).count();
        if readers == 0 && slots.len() < limit {
            let reader = self.claim(Take::Reader, 1).await?;
            if !reader.is_empty() {
                self.start(runs, slots, Slot::Reader, reader);
            }
        }
        // With one slot in all it takes whatever is due; with more, one is
        // the readers' whether or not a reader is waiting. The others take a
        // waiting reader first too, alone: a shared claim holds none.
        let shared_limit = if limit >= 2 { limit - 1 } else { 1 };
        let shared = slots.values().filter(|s| **s == Slot::Shared).count();
        let free = shared_limit
            .saturating_sub(shared)
            .min(limit.saturating_sub(slots.len()));
        if free == 0 {
            return Ok(());
        }
        let batch = self.settings.batch;
        let wanted = i64::try_from(free.saturating_mul(batch)).unwrap_or(i64::MAX);
        let due = jobs::due_shared(&self.pool, jobs::now(), wanted).await?;
        let per_run = usize::try_from(due)
            .unwrap_or(0)
            .div_ceil(free)
            .clamp(1, batch);
        for _ in 0..free {
            // A retry before new work: it has waited once already, and
            // behind a long backfill it would wait until retention drops it.
            let mut claimed = self.claim(Take::Reader, 1).await?;
            if claimed.is_empty() {
                claimed = self.claim(Take::Alone, 1).await?;
            }
            if claimed.is_empty() {
                claimed = self.claim(Take::Shared, per_run).await?;
            }
            if claimed.is_empty() {
                break;
            }
            self.start(runs, slots, Slot::Shared, claimed);
        }
        Ok(())
    }

    async fn claim(&self, take: Take, limit: usize) -> Result<Vec<Claimed>, sqlx::Error> {
        let lease = self.renderer.time_limit(limit) + LEASE_MARGIN;
        jobs::claim(
            &self.pool,
            jobs::now(),
            lease,
            take,
            i64::try_from(limit).unwrap_or(i64::MAX),
        )
        .await
    }

    fn start(
        self: &Arc<Self>,
        runs: &mut JoinSet<bool>,
        slots: &mut HashMap<Id, Slot>,
        slot: Slot,
        claimed: Vec<Claimed>,
    ) {
        let worker = self.clone();
        let handle = runs.spawn(async move { worker.run_batch(claimed).await });
        slots.insert(handle.id(), slot);
    }

    /// Works one claim off; answers whether the renderer could not run.
    /// While it does, the claim's jobs are noted as held; a run that is ended
    /// from outside leaves the note for [`Worker::give_back_held`]. A run
    /// that panics takes its note with it: its claim stays counted and its
    /// jobs wait for their lease, so a job that panics its run every time
    /// ends `failed` and is not given back for ever.
    async fn run_batch(&self, claimed: Vec<Claimed>) -> bool {
        let Some(claim) = claimed.first().map(|job| job.claim) else {
            return false;
        };
        let ids: Vec<String> = claimed.iter().map(|c| c.entity_id.clone()).collect();
        self.holding.lock().insert(claim, ids.clone());
        let outcome = AssertUnwindSafe(self.work_off(claimed, claim, ids))
            .catch_unwind()
            .await;
        self.holding.lock().remove(&claim);
        match outcome {
            Ok(fault) => fault,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }

    /// Every job of the claim ends closed, given back or failed here, each on
    /// its own: what goes wrong for one does not hold the others.
    async fn work_off(&self, claimed: Vec<Claimed>, claim: uuid::Uuid, ids: Vec<String>) -> bool {
        let seen = match self.look(&ids).await {
            Ok(seen) => seen,
            Err(e) => {
                // The database, not an avatar: nothing is counted.
                let error = format!("reading the deployments failed: {e}");
                self.give_back(&ids, claim, false, FAULT_DELAY, &error)
                    .await;
                return false;
            }
        };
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
            match self.judge(job, seen.get(&job.entity_id)).await {
                Ok(Verdict::Close(closed)) => {
                    match self.close(&job.entity_id, claim, closed).await {
                        Ok(()) => finished(closed.label()),
                        Err(e) => {
                            self.failed(&job.entity_id, claim, &format!("closing failed: {e}"))
                                .await
                        }
                    }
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
            return false;
        }

        let shared = entries.len() > 1;
        let started = Instant::now();
        let run = self.renderer.draw(entries.clone()).await;
        dcl_metrics::histogram!("profile_images_render_run_seconds")
            .record(started.elapsed().as_secs_f64());
        let result = match run.fault {
            Some(Fault::NotStarted) => "not_started",
            Some(Fault::Crashed) => "crashed",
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
        run.fault.is_some()
    }

    async fn close(&self, entity: &str, claim: uuid::Uuid, closed: Closed) -> anyhow::Result<()> {
        let mut conn = self.pool.acquire().await?;
        if !jobs::close(&mut conn, entity, claim, closed, None, jobs::now()).await? {
            tracing::debug!(entity, "a profile image job was taken by another worker");
        }
        Ok(())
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

    /// Whether `job` needs the renderer, in this order: no profile here or a
    /// replaced one nobody waits for (superseded); withheld, pictures already
    /// stored, the profile's own snapshot files, no avatar (skipped); an
    /// avatar another entity was drawn with (its pictures are kept for this
    /// one); otherwise the avatar to draw.
    async fn judge(&self, job: &Claimed, seen: Option<&Seen>) -> anyhow::Result<Verdict> {
        let entity = job.entity_id.as_str();
        let Some(seen) = seen.filter(|s| s.entity_type == "profile") else {
            return Ok(Verdict::Close(Closed::Superseded));
        };
        if seen.replaced {
            return Ok(Verdict::Close(Closed::Superseded));
        }
        if self.storage.withholds(entity) {
            return Ok(Verdict::Close(Closed::Skipped));
        }
        // Stored means readable, as a reader needs them: a row whose blob
        // cannot be read is drawn again.
        if self.cache.get(entity, ImageKind::Face).await.is_some()
            && self.cache.get(entity, ImageKind::Body).await.is_some()
        {
            return Ok(Verdict::Close(Closed::Skipped));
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
            return Ok(Verdict::Close(Closed::Skipped));
        }
        let Some(avatar) = seen.avatar.as_ref().map(|a| &a.0).filter(|a| a.is_object()) else {
            return Ok(Verdict::Close(Closed::Skipped));
        };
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

    /// The gauges: slots on every pass, the backlog once per poll interval
    /// (it counts the open jobs).
    async fn report(
        &self,
        slots: &HashMap<Id, Slot>,
        limit: usize,
        reported: &mut Option<Instant>,
    ) {
        for slot in [Slot::Reader, Slot::Shared] {
            let running = slots.values().filter(|s| **s == slot).count();
            dcl_metrics::gauge!("profile_images_renderers", "slot" => slot.label())
                .set(crate::casts::approx_len_f64(running));
        }
        dcl_metrics::gauge!("profile_images_render_ceiling")
            .set(crate::casts::approx_len_f64(limit));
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
/// pictures drawn with its old content until they pass the cache lifetime.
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
