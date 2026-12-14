//! Bounded worker lifecycle: named background tasks spawned with a
//! [`CancellationToken`], each reporting its progress and last error, all
//! cancelled at shutdown and awaited in reverse start order under one
//! deadline. The sync orchestrator is the first job; the mirrors are
//! [`Jobs::spawn_periodic`] loops on top of it.
//!
//! Several `catalyst serve` processes may share one database. A job is either
//! local (it keeps this process's own memory current: a projection reload, a
//! cache sweep, a buffer flush) and runs in every process, or fleet-wide (it
//! changes the shared database, the storage tree or an upstream) and must run
//! in one process at a time. Fleet-wide jobs go through [`Jobs::spawn_leased`]
//! and [`Jobs::spawn_periodic_leased`]: the job runs while this process holds
//! a Postgres session advisory lock named after it ([`Leases`]), stands by
//! polling for the lock while another process holds it, and is cancelled and
//! sent back to standby when the lease connection is lost. A process built
//! with [`Jobs::with_fleet_jobs`] false stands fleet-wide jobs down unless
//! [`Jobs::with_standby_jobs`] explicitly enables their leases. One built
//! with [`Jobs::new`] and no leases (tests, a node
//! that never runs a second process) runs them unconditionally.
//!
//! The lease keeps a fleet-wide job to one runner at a time only up to its
//! cancellation point. Every lease statement and the keeper's wait for the
//! lease session are bounded by [`LeaseSettings::keepalive`], so this process
//! notices a lost lease within a few keepalives. Cancellation is cooperative:
//! a periodic job stops between passes, and the pass already running when
//! the lease is lost finishes while another process may already have taken
//! the lease and started its own. An advisory lock carries no fencing token,
//! so each acquisition claims a generation in `ops.job_lease_fence` on the
//! session that holds the lock ([`Fence`]). A pass checks it in each of its
//! transactions just before the commit ([`JobContext::check_fence`]): once the
//! successor's claim committed, no transaction of the older pass that makes
//! the check commits. Effects outside a database transaction (an upstream
//! call, a blob) cannot be made atomic with the check and keep their own
//! guard (a durable claim on the row, a compare against a value read).

mod instrumentation;
pub use instrumentation::FAMILIES;

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::FutureExt;
use parking_lot::Mutex;
use sqlx::PgPool;
use sqlx::postgres::PgConnection;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Running,
    /// A fleet-wide job waiting for its lease: another process holds it.
    Standby,
    /// A fleet-wide job this process is ineligible to run.
    StoodDown,
    Finished,
    Failed,
}

#[derive(Debug, Clone)]
pub struct JobReport {
    pub name: String,
    pub state: JobState,
    pub started_at: Instant,
    pub progress: Option<String>,
    pub last_error: Option<String>,
    /// Passes completed, whatever their outcome: a periodic job counts one
    /// per run of its task, a hand-rolled loop through [`JobContext::pass_done`].
    pub passes: u64,
    pub fleet_wide: bool,
}

#[derive(Default)]
struct Trace {
    progress_version: u64,
    progress: Option<String>,
    last_error: Option<String>,
    state: Option<JobState>,
    passes: u64,
    fleet_wide: bool,
}

/// Handed to the job body: its cancellation token and the trace it reports into.
#[derive(Clone)]
pub struct JobContext {
    pub cancel: CancellationToken,
    trace: Arc<Mutex<Trace>>,
    name: Arc<str>,
    lease: Option<LeaseControl>,
}

/// The lease a fleet-wide job body runs under, one value per acquisition:
/// the control operations that must run on the session holding the lease
/// (granting a fencing generation) go through it. A body run without leases
/// (tests, a node that never runs a second process) has none.
#[derive(Clone)]
pub struct LeaseControl {
    leases: Arc<Leases>,
    name: Arc<str>,
    lost: CancellationToken,
    acquisition: u64,
    fence: Fence,
}

/// The fencing generation one acquisition of a lease claimed. A transaction
/// that writes under the lease calls [`Fence::check`] just before its commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fence {
    namespace: Arc<str>,
    name: Arc<str>,
    generation: i64,
}

/// Why a fenced transaction must not commit.
#[derive(Debug)]
pub enum FenceError {
    /// Another acquisition claimed the lease: this pass is stale.
    Fenced {
        name: String,
        held: i64,
        current: Option<i64>,
    },
    /// The check itself failed; the transaction is not known to be current.
    Database(sqlx::Error),
}

impl std::fmt::Display for FenceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fenced {
                name,
                held,
                current,
            } => write!(
                f,
                "the lease {name:?} was taken again (this pass holds generation {held}, the lease is at {}): the transaction is not committed",
                current.map_or("none".to_string(), |g| g.to_string())
            ),
            Self::Database(err) => write!(f, "checking the lease generation: {err}"),
        }
    }
}

impl std::error::Error for FenceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fenced { .. } => None,
            Self::Database(err) => Some(err),
        }
    }
}

impl FenceError {
    /// Whether the pass is stale, as opposed to a check that failed.
    pub fn is_fenced(&self) -> bool {
        matches!(self, Self::Fenced { .. })
    }
}

impl Fence {
    /// The generation this acquisition claimed.
    pub fn generation(&self) -> i64 {
        self.generation
    }

    /// Fails unless this acquisition is still the lease's latest. Call it in
    /// the transaction that writes, as its last statement before `COMMIT`:
    /// it holds the fence row `FOR SHARE` until the transaction ends, and the
    /// next acquisition's claim waits for that lock. So a transaction that
    /// passed the check commits before the claim, and one that checks after
    /// the claim is refused. Checked early, a long transaction would hold the
    /// next acquisition back until it ends (or until that claim times out).
    pub async fn check(&self, tx: &mut PgConnection) -> Result<(), FenceError> {
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM ops.job_lease_fence WHERE namespace = $1 AND name = $2 FOR SHARE",
        )
        .bind(&*self.namespace)
        .bind(&*self.name)
        .fetch_optional(tx)
        .await
        .map_err(FenceError::Database)?;
        if current == Some(self.generation) {
            Ok(())
        } else {
            Err(FenceError::Fenced {
                name: self.name.to_string(),
                held: self.generation,
                current,
            })
        }
    }
}

static LEASE_ACQUISITIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl LeaseControl {
    fn of(guard: &LeaseGuard) -> Self {
        Self {
            leases: guard.leases.clone(),
            name: Arc::from(guard.name.as_str()),
            lost: guard.lost.clone(),
            acquisition: guard.acquisition,
            fence: guard.fence.clone(),
        }
    }

    /// This acquisition's fencing generation.
    pub fn fence(&self) -> &Fence {
        &self.fence
    }

    /// Distinct for every time this process took a lease: a body that grants
    /// itself a generation per acquisition grants a new one when it changes.
    pub fn acquisition(&self) -> u64 {
        self.acquisition
    }

    /// Cancelled when the lease connection was lost.
    pub fn lost(&self) -> &CancellationToken {
        &self.lost
    }

    /// [`LeaseGuard::with_connection`] for the lease this body runs under.
    pub async fn with_connection<T, F>(&self, operation: F) -> sqlx::Result<T>
    where
        T: Send,
        F: for<'connection> FnOnce(
                &'connection mut PgConnection,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = sqlx::Result<T>> + Send + 'connection>,
            > + Send,
    {
        self.leases
            .with_held_connection(&self.name, self.acquisition, &self.lost, false, operation)
            .await
    }
}

/// [`Fence::check`] when there is a fence; `None` (no leases, or a caller
/// outside a leased job) checks nothing.
pub async fn check_fence(fence: Option<&Fence>, tx: &mut PgConnection) -> Result<(), FenceError> {
    match fence {
        Some(fence) => fence.check(tx).await,
        None => Ok(()),
    }
}

impl JobContext {
    /// The lease this body runs under, when the job is leased and this
    /// process has leases.
    /// The fencing generation of the lease this body runs under; `None`
    /// without leases.
    pub fn fence(&self) -> Option<&Fence> {
        self.lease.as_ref().map(LeaseControl::fence)
    }

    /// [`Fence::check`] for the lease this body runs under, as the last
    /// statement of a transaction that writes. Without leases (tests, a node
    /// that never runs a second process) there is nothing to check.
    pub async fn check_fence(&self, tx: &mut PgConnection) -> Result<(), FenceError> {
        check_fence(self.fence(), tx).await
    }

    pub fn lease(&self) -> Option<&LeaseControl> {
        self.lease.as_ref()
    }

    /// One line of where the job is; replaces the previous one.
    pub fn progress(&self, msg: impl Into<String>) {
        let mut trace = self.trace.lock();
        trace.progress_version = trace.progress_version.wrapping_add(1);
        trace.progress = Some(msg.into());
    }

    /// The most recent error the job survived (a stream reconnect, a failed cycle).
    pub fn error(&self, msg: impl Into<String>) {
        self.trace.lock().last_error = Some(msg.into());
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// One pass of the job's loop is over, whatever its outcome. The first
    /// logs `first pass done`, the marker a test waits on before it judges
    /// what the job did.
    pub fn pass_done(&self) {
        let passes = {
            let mut t = self.trace.lock();
            t.passes += 1;
            t.passes
        };
        if passes == 1 {
            tracing::info!(job = %self.name, "first pass done");
        }
    }

    /// Sets the state the job report shows (`None`: running), for a job
    /// that schedules its own leased work.
    pub fn set_state(&self, state: Option<JobState>) {
        self.trace.lock().state = state;
    }
}

struct Job {
    name: String,
    started_at: Instant,
    cancel: CancellationToken,
    trace: Arc<Mutex<Trace>>,
    handle: Option<JoinHandle<()>>,
}

/// The registry. One per process; `shutdown` is the only way a job ends
/// early, so every job body must watch its token.
pub struct Jobs {
    root: CancellationToken,
    jobs: Mutex<Vec<Job>>,
    leases: Option<Arc<Leases>>,
    /// The lease names this process spawned jobs under.
    leased: Mutex<Vec<String>>,
    fleet_jobs: bool,
    standby_jobs: &'static [&'static str],
    first_pass_now: bool,
}

impl Default for Jobs {
    fn default() -> Self {
        Self::new()
    }
}

impl Jobs {
    /// No leases: fleet-wide jobs run unconditionally, as in a single process.
    pub fn new() -> Self {
        Self {
            root: CancellationToken::new(),
            jobs: Mutex::new(Vec::new()),
            leased: Mutex::new(Vec::new()),
            leases: None,
            fleet_jobs: true,
            standby_jobs: &[],
            first_pass_now: false,
        }
    }

    /// Fleet-wide jobs run only while this process holds their lease in
    /// `pool`'s database. Spawns the lease keeper as the job `job-leases`,
    /// so it must be called on the runtime.
    pub fn with_leases(pool: PgPool, settings: LeaseSettings) -> Self {
        let leases = Arc::new(Leases::new(pool, settings));
        let jobs = Self {
            root: CancellationToken::new(),
            jobs: Mutex::new(Vec::new()),
            leased: Mutex::new(Vec::new()),
            leases: Some(leases.clone()),
            fleet_jobs: true,
            standby_jobs: &[],
            first_pass_now: false,
        };
        let keepalive = leases.settings.keepalive;
        jobs.spawn("job-leases", move |ctx| async move {
            loop {
                if !sleep_or_cancel(&ctx.cancel, keepalive).await {
                    return Ok(());
                }
                leases.keepalive_once().await;
                ctx.progress(format!("{} lease(s) held", leases.held_count()));
            }
        });
        jobs
    }

    /// Disable general fleet work on an API replica. Explicit standby leases
    /// and per-process jobs have their own eligibility.
    pub fn with_fleet_jobs(mut self, enabled: bool) -> Self {
        self.fleet_jobs = enabled;
        self
    }

    /// A fleet-disabled replica can compete for these named jobs when using
    /// real leases. The single-process, unleased fallback never applies here.
    pub fn with_standby_jobs(mut self, names: &'static [&'static str]) -> Self {
        self.standby_jobs = names;
        self
    }

    /// `true`: every periodic job runs its first pass as soon as it is
    /// spawned (or its lease is taken), without jitter or a first interval,
    /// so a test sees each job's first pass within seconds of startup.
    pub fn with_first_pass_now(mut self, enabled: bool) -> Self {
        self.first_pass_now = enabled;
        self
    }

    /// Whether manually scheduled periodic jobs should also bypass their initial delay.
    pub fn first_pass_now(&self) -> bool {
        self.first_pass_now
    }

    /// Whether this process runs fleet-wide jobs ([`Jobs::with_fleet_jobs`]):
    /// a job that takes leases itself stands down when it does not.
    pub fn fleet_jobs(&self) -> bool {
        self.fleet_jobs
    }

    /// `cfg` as this registry runs a periodic job: with
    /// [`Jobs::with_first_pass_now`], the first pass right away.
    pub fn periodic_cfg(&self, cfg: PeriodicCfg) -> PeriodicCfg {
        if self.first_pass_now {
            PeriodicCfg {
                run_on_start: true,
                jitter: Duration::ZERO,
                ..cfg
            }
        } else {
            cfg
        }
    }

    pub fn leases(&self) -> Option<&Arc<Leases>> {
        self.leases.as_ref()
    }

    /// Fails when two leased jobs spawned so far have one lock key: they
    /// would share one advisory lock and run together, or never. A process
    /// calls it once its jobs are spawned and refuses to start on an error.
    /// A name taken later is checked when it is acquired.
    pub async fn verify_lease_names(&self) -> anyhow::Result<()> {
        let Some(leases) = &self.leases else {
            return Ok(());
        };
        let names = self.leased.lock().clone();
        let collisions = leases.name_collisions(&names).await?;
        if collisions.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = collisions.iter().map(ToString::to_string).collect();
        anyhow::bail!("{}", list.join("; "))
    }

    /// Spawns `body` on the runtime as job `name`. An `Err` return or a panic
    /// marks the job failed with the message; `Ok` marks it finished. A
    /// finished or failed entry of the same name is replaced.
    pub fn spawn<F, Fut>(&self, name: impl Into<String>, body: F) -> CancellationToken
    where
        F: FnOnce(JobContext) -> Fut,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.spawn_with_token(name, self.root.child_token(), false, body)
    }

    /// Like [`Jobs::spawn`], under `parent`: the job ends when the parent
    /// job's token is cancelled (a leased job's helpers end with its lease).
    pub fn spawn_scoped<F, Fut>(
        &self,
        parent: &JobContext,
        name: impl Into<String>,
        body: F,
    ) -> CancellationToken
    where
        F: FnOnce(JobContext) -> Fut,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.spawn_with_token(name, parent.cancel.child_token(), false, body)
    }

    fn spawn_with_token<F, Fut>(
        &self,
        name: impl Into<String>,
        cancel: CancellationToken,
        fleet_wide: bool,
        body: F,
    ) -> CancellationToken
    where
        F: FnOnce(JobContext) -> Fut,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let name = name.into();
        let trace = Arc::new(Mutex::new(Trace {
            fleet_wide,
            ..Trace::default()
        }));
        let ctx = JobContext {
            cancel: cancel.clone(),
            trace: trace.clone(),
            name: Arc::from(name.as_str()),
            lease: None,
        };
        self.start(name, cancel, trace, Box::pin(body(ctx)))
    }

    /// Not generic, so the task harness and the outcome block compile once here.
    fn start(
        &self,
        name: String,
        cancel: CancellationToken,
        trace: Arc<Mutex<Trace>>,
        fut: JobFuture,
    ) -> CancellationToken {
        let task_trace = trace.clone();
        let task_name = name.clone();
        let handle = tokio::spawn(async move {
            let result = catch_panic(fut).await;
            let mut t = task_trace.lock();
            match result {
                Ok(Ok(())) => {
                    tracing::info!(job = %task_name, "job finished");
                    t.state = Some(JobState::Finished);
                }
                Ok(Err(e)) => {
                    tracing::error!(job = %task_name, error = %e, "job failed");
                    t.last_error = Some(e.to_string());
                    t.state = Some(JobState::Failed);
                }
                Err(msg) => {
                    tracing::error!(job = %task_name, panic = %msg, "job panicked");
                    t.last_error = Some(format!("panic: {msg}"));
                    t.state = Some(JobState::Failed);
                }
            }
        });
        tracing::info!(job = %name, "job started");
        let mut jobs = self.jobs.lock();
        jobs.retain(|job| {
            job.name != name || job.handle.as_ref().is_some_and(|h| !h.is_finished())
        });
        jobs.push(Job {
            name,
            started_at: Instant::now(),
            cancel: cancel.clone(),
            trace,
            handle: Some(handle),
        });
        cancel
    }

    /// A fleet-wide job: `body` runs while this process holds the lease
    /// named `name` and is called again after every standby. It is cancelled
    /// (through its context's token) when the lease is lost, and its helpers
    /// spawned with [`Jobs::spawn_scoped`] end with it. Cancellation does not
    /// interrupt the body: the job returns to standby only once the body
    /// returns, and another process may run the job meanwhile (see the module
    /// docs on fencing). An `Err` or a panic releases the
    /// lease and retries after a backoff, so a fleet-wide job never stays
    /// dead while a process could run it; `Ok` finishes the job. Without
    /// leases the body runs once, as [`Jobs::spawn`] would run it.
    pub fn spawn_leased<F, Fut>(&self, name: impl Into<String>, body: F) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        self.spawn_leased_boxed(name.into(), boxed_body(body))
    }

    fn spawn_leased_boxed(&self, name: String, mut body: JobBody) -> CancellationToken {
        let lease_name = name.clone();
        let leases = self.leases.clone();
        let eligible =
            self.fleet_jobs || (leases.is_some() && self.standby_jobs.contains(&name.as_str()));
        if eligible && leases.is_some() {
            self.leased.lock().push(name.clone());
        }
        self.spawn_with_token(name, self.root.child_token(), true, move |ctx| async move {
            if !eligible {
                ctx.set_state(Some(JobState::StoodDown));
                ctx.progress("stood down: this process does not run this fleet job");
                ctx.cancel.cancelled().await;
                return Ok(());
            }
            let Some(leases) = leases else {
                return body(ctx).await;
            };
            let mut failures: u32 = 0;
            loop {
                let Some(guard) = wait_for_lease(&leases, &lease_name, &ctx).await else {
                    return Ok(());
                };
                ctx.set_state(None);
                ctx.progress("lease acquired");
                tracing::info!(job = %lease_name, "lease acquired");
                let run = ctx.cancel.child_token();
                let run_ctx = JobContext {
                    cancel: run.clone(),
                    trace: ctx.trace.clone(),
                    name: ctx.name.clone(),
                    lease: Some(LeaseControl::of(&guard)),
                };
                let fut = catch_panic(async { body(run_ctx).await }).map(|outcome| {
                    outcome.unwrap_or_else(|panic| Err(anyhow::anyhow!("panic: {panic}")))
                });
                tokio::pin!(fut);
                let lost = guard.lost.clone();
                let outcome = tokio::select! {
                    result = &mut fut => Some(result),
                    _ = lost.cancelled() => None,
                };
                run.cancel();
                match outcome {
                    Some(Ok(())) => {
                        guard.release().await;
                        return Ok(());
                    }
                    Some(Err(err)) if ctx.cancel.is_cancelled() => {
                        guard.release().await;
                        return Err(err);
                    }
                    Some(Err(err)) => {
                        failures += 1;
                        let wait = leases
                            .settings
                            .poll
                            .saturating_mul(1u32 << failures.min(6))
                            .min(Duration::from_secs(600));
                        tracing::error!(job = %lease_name, error = %format!("{err:#}"), wait_ms = millis(wait), "leased job failed; releasing the lease and retrying");
                        ctx.error(format!("{err:#}"));
                        ctx.progress(format!("failed; retrying in {} s", wait.as_secs()));
                        guard.release().await;
                        if !sleep_or_cancel(&ctx.cancel, wait).await {
                            return Ok(());
                        }
                    }
                    None => {
                        tracing::warn!(job = %lease_name, "lease lost; stopping and standing by");
                        ctx.error(format!(
                            "lease lost: {}",
                            leases
                                .last_loss()
                                .as_deref()
                                .unwrap_or("the lease connection dropped")
                        ));
                        ctx.progress("lease lost; stopping");
                        if let Err(err) = fut.await {
                            tracing::warn!(job = %lease_name, error = %format!("{err:#}"), "run ended with an error after the lease was lost");
                        }
                        drop(guard);
                    }
                }
            }
        })
    }

    /// A periodic pass as one job: `task` runs once per [`PeriodicCfg::interval`]
    /// (sleep-after-work, so a slow upstream is never hit back to back), the
    /// first pass right away or after one interval, optionally jittered so a
    /// restarted fleet does not hit the same upstream in lockstep. A failed
    /// or panicking pass is reported through the job trace and, with
    /// [`PeriodicCfg::with_error_backoff`], doubles the wait up to the cap
    /// until a pass succeeds; the loop itself only ends at shutdown.
    pub fn spawn_periodic<F, Fut>(
        &self,
        name: impl Into<String>,
        cfg: PeriodicCfg,
        task: F,
    ) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let task = fixed_periodic_body(cfg.interval, task);
        self.spawn_periodic_boxed(name.into(), cfg, task, None)
    }

    /// Run on a shared monotonic schedule. A missed tick never builds an unbounded queue.
    pub fn spawn_periodic_at<F, Fut>(
        &self,
        name: impl Into<String>,
        start: tokio::time::Instant,
        interval: Duration,
        task: F,
    ) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let mut ticks = tokio::time::interval_at(start, interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        self.spawn_periodic_boxed(
            name.into(),
            PeriodicCfg::every(interval),
            fixed_periodic_body(interval, task),
            Some(ticks),
        )
    }

    fn spawn_periodic_boxed(
        &self,
        name: String,
        cfg: PeriodicCfg,
        task: JobBody<Duration>,
        ticks: Option<tokio::time::Interval>,
    ) -> CancellationToken {
        let log_name = name.clone();
        let cfg = self.periodic_cfg(cfg);
        let task = Arc::new(tokio::sync::Mutex::new(task));
        self.spawn(name, move |ctx| {
            run_periodic(ctx, log_name, cfg, task, ticks)
        })
    }

    /// [`Jobs::spawn_periodic`] under `parent` (see [`Jobs::spawn_scoped`]).
    pub fn spawn_periodic_scoped<F, Fut>(
        &self,
        parent: &JobContext,
        name: impl Into<String>,
        cfg: PeriodicCfg,
        task: F,
    ) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let task = fixed_periodic_body(cfg.interval, task);
        self.spawn_periodic_scoped_boxed(parent, name.into(), cfg, task)
    }

    fn spawn_periodic_scoped_boxed(
        &self,
        parent: &JobContext,
        name: String,
        cfg: PeriodicCfg,
        task: JobBody<Duration>,
    ) -> CancellationToken {
        let log_name = name.clone();
        let cfg = self.periodic_cfg(cfg);
        let task = Arc::new(tokio::sync::Mutex::new(task));
        self.spawn_with_token(name, parent.cancel.child_token(), false, move |ctx| {
            run_periodic(ctx, log_name, cfg, task, None)
        })
    }

    /// A fleet-wide periodic pass: [`Jobs::spawn_periodic`] running only while
    /// this process holds the lease named `name` (see [`Jobs::spawn_leased`]).
    /// The first-pass timing of `cfg` applies each time the lease is taken.
    pub fn spawn_periodic_leased<F, Fut>(
        &self,
        name: impl Into<String>,
        cfg: PeriodicCfg,
        task: F,
    ) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let task = fixed_periodic_body(cfg.interval, task);
        self.spawn_periodic_leased_boxed(name.into(), cfg, task)
    }

    /// A leased periodic job whose successful pass returns the delay before its next pass.
    /// Startup, failed passes and lease handoff follow the same policy as a fixed schedule.
    pub fn spawn_periodic_leased_with_delay<F, Fut>(
        &self,
        name: impl Into<String>,
        cfg: PeriodicCfg,
        task: F,
    ) -> CancellationToken
    where
        F: FnMut(JobContext) -> Fut + Send + 'static,
        Fut: Future<Output = anyhow::Result<Duration>> + Send + 'static,
    {
        self.spawn_periodic_leased_boxed(name.into(), cfg, boxed_body(task))
    }

    fn spawn_periodic_leased_boxed(
        &self,
        name: String,
        cfg: PeriodicCfg,
        task: JobBody<Duration>,
    ) -> CancellationToken {
        let log_name = name.clone();
        let cfg = self.periodic_cfg(cfg);
        let task = Arc::new(tokio::sync::Mutex::new(task));
        self.spawn_leased_boxed(
            name,
            boxed_body(move |ctx| {
                run_periodic(ctx, log_name.clone(), cfg.clone(), task.clone(), None)
            }),
        )
    }

    pub fn report(&self) -> Vec<JobReport> {
        self.jobs
            .lock()
            .iter()
            .map(|job| {
                let t = job.trace.lock();
                JobReport {
                    name: job.name.clone(),
                    state: t.state.unwrap_or(JobState::Running),
                    started_at: job.started_at,
                    progress: t.progress.clone(),
                    last_error: t.last_error.clone(),
                    passes: t.passes,
                    fleet_wide: t.fleet_wide,
                }
            })
            .collect()
    }

    /// A token cancelled when `shutdown` starts, for work that is not a job of its own.
    pub fn root_token(&self) -> CancellationToken {
        self.root.clone()
    }

    /// Cancels every job, then waits for them in reverse start order: the
    /// remainder of `timeout` is shared, and a job still running when it runs
    /// out is aborted. Returns the names that had to be aborted. The lease
    /// connection closes with the process and Postgres releases its locks.
    pub async fn shutdown(&self, timeout: Duration) -> Vec<String> {
        self.root.cancel();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut jobs: Vec<Job> = std::mem::take(&mut *self.jobs.lock());
        let mut aborted = Vec::new();
        while let Some(mut job) = jobs.pop() {
            job.cancel.cancel();
            let Some(handle) = job.handle.take() else {
                continue;
            };
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let abort = handle.abort_handle();
            match tokio::time::timeout(remaining, handle).await {
                Ok(_) => tracing::info!(job = %job.name, "job stopped"),
                Err(_) => {
                    tracing::warn!(job = %job.name, "job did not stop in time; aborting");
                    abort.abort();
                    aborted.push(job.name.clone());
                }
            }
        }
        if let Some(leases) = &self.leases {
            leases.close().await;
        }
        aborted
    }
}

type JobFuture<T = ()> = std::pin::Pin<Box<dyn Future<Output = anyhow::Result<T>> + Send>>;
type JobBody<T = ()> = Box<dyn FnMut(JobContext) -> JobFuture<T> + Send>;

/// Erases a job body so the job machinery is compiled once, not per caller.
fn boxed_body<F, Fut, T>(mut body: F) -> JobBody<T>
where
    F: FnMut(JobContext) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<T>> + Send + 'static,
{
    Box::new(move |ctx| Box::pin(body(ctx)))
}

fn fixed_periodic_body<F, Fut>(interval: Duration, mut task: F) -> JobBody<Duration>
where
    F: FnMut(JobContext) -> Fut + Send + 'static,
    Fut: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    boxed_body(move |ctx| {
        let pass = task(ctx);
        async move { pass.await.map(|()| interval) }
    })
}

async fn run_periodic(
    ctx: JobContext,
    log_name: String,
    cfg: PeriodicCfg,
    task: Arc<tokio::sync::Mutex<JobBody<Duration>>>,
    mut ticks: Option<tokio::time::Interval>,
) -> anyhow::Result<()> {
    let metrics = instrumentation::PeriodicJob::new(&log_name);
    let first_delay = cfg.first_delay(&log_name);
    tracing::info!(
        job = %log_name,
        first_pass_in_ms = millis(first_delay),
        "periodic job armed"
    );
    if ticks.is_none() && !sleep_or_cancel(&ctx.cancel, first_delay).await {
        return Ok(());
    }
    tracing::info!(
        job = %log_name,
        interval_ms = millis(cfg.interval),
        "periodic job started"
    );
    let mut pass: u64 = 0;
    let mut failures: u32 = 0;
    loop {
        if let Some(ticks) = ticks.as_mut() {
            tokio::select! { biased; _ = ctx.cancel.cancelled() => return Ok(()), _ = ticks.tick() => {} }
        }
        pass += 1;
        let started = tokio::time::Instant::now();
        let version = ctx.trace.lock().progress_version;
        let observation = metrics.begin();
        let outcome = catch_panic(async {
            let fut = (task.lock().await)(ctx.clone());
            fut.await
        })
        .await;
        let elapsed = started.elapsed();
        let elapsed_ms = millis(elapsed);
        observation.finish(
            match &outcome {
                Ok(Ok(_)) => "success",
                Ok(Err(_)) => "error",
                Err(_) => "panic",
            },
            elapsed,
        );
        let wait = match outcome {
            Ok(Ok(next_delay)) => {
                failures = 0;
                tracing::debug!(job = %log_name, pass, elapsed_ms, "pass ok");
                let mut trace = ctx.trace.lock();
                let detail = (trace.progress_version != version)
                    .then(|| trace.progress.take())
                    .flatten();
                trace.progress = Some(match detail {
                    Some(detail) => format!("pass {pass} ok in {elapsed_ms} ms: {detail}"),
                    None => format!("pass {pass} ok in {elapsed_ms} ms"),
                });
                next_delay
            }
            Ok(Err(err)) => {
                failures += 1;
                let wait = cfg.wait_after_failure(failures);
                tracing::warn!(job = %log_name, pass, elapsed_ms, err = %format!("{err:#}"), wait_ms = millis(wait), "pass failed");
                ctx.error(format!("pass {pass}: {err:#}"));
                ctx.progress(format!("pass {pass} failed; next in {} s", wait.as_secs()));
                wait
            }
            Err(msg) => {
                failures += 1;
                let wait = cfg.wait_after_failure(failures);
                tracing::error!(job = %log_name, pass, elapsed_ms, panic = %msg, "pass panicked");
                ctx.error(format!("pass {pass}: panic: {msg}"));
                ctx.progress(format!(
                    "pass {pass} panicked; next in {} s",
                    wait.as_secs()
                ));
                wait
            }
        };
        ctx.pass_done();
        if ticks.is_none() && !sleep_or_cancel(&ctx.cancel, wait).await {
            return Ok(());
        }
    }
}

/// Polls for the lease until it is taken (`Some`) or the job is cancelled (`None`).
async fn wait_for_lease(leases: &Arc<Leases>, name: &str, ctx: &JobContext) -> Option<LeaseGuard> {
    let mut announced = false;
    loop {
        match leases.try_acquire(name).await {
            Ok(Some(guard)) => return Some(guard),
            Ok(None) => {
                if !announced {
                    tracing::info!(job = %name, "standby: another process holds the lease");
                    announced = true;
                }
                ctx.set_state(Some(JobState::Standby));
                ctx.progress("standby: another process holds the lease");
            }
            Err(err) => {
                tracing::warn!(job = %name, error = %err, "standby: the lease connection is unavailable");
                ctx.set_state(Some(JobState::Standby));
                ctx.error(format!("lease: {err}"));
                ctx.progress("standby: the lease connection is unavailable");
            }
        }
        let wait = leases.settings.standby_wait(name);
        if !sleep_or_cancel(&ctx.cancel, wait).await {
            return None;
        }
    }
}

/// Timing of the lease connection ([`Jobs::with_leases`]).
#[derive(Clone, Debug)]
pub struct LeaseSettings {
    /// Prefix of every lock name: two fleets on one cluster must not share it.
    pub namespace: String,
    /// How often a standby job asks for its lease again (plus up to a quarter of jitter).
    pub poll: Duration,
    /// How often the lease connection is checked. A check that fails or takes
    /// longer than this loses every lease this process holds.
    pub keepalive: Duration,
}

impl LeaseSettings {
    /// The settings a process reads from its configuration, in milliseconds
    /// (`JOB_LEASE_KEEPALIVE_MS`, `JOB_LEASE_POLL_MS`), checked with
    /// [`LeaseSettings::check`].
    pub fn from_millis(
        namespace: impl Into<String>,
        keepalive_ms: u64,
        poll_ms: u64,
    ) -> Result<Self, String> {
        let settings = Self {
            namespace: namespace.into(),
            poll: Duration::from_millis(poll_ms),
            keepalive: Duration::from_millis(keepalive_ms),
        };
        settings.check()?;
        Ok(settings)
    }

    /// Refuses timings a fleet cannot run on: a keepalive under
    /// [`MIN_LEASE_KEEPALIVE_MS`], and a poll shorter than the keepalive,
    /// which asks for a lease more often than its holder can notice losing
    /// it.
    pub fn check(&self) -> Result<(), String> {
        if self.namespace.is_empty() {
            return Err("the job lease namespace is empty".into());
        }
        if self.keepalive < Duration::from_millis(MIN_LEASE_KEEPALIVE_MS) {
            return Err(format!(
                "the job lease keepalive is {} ms; it must be at least {MIN_LEASE_KEEPALIVE_MS} ms",
                millis(self.keepalive)
            ));
        }
        if self.poll < self.keepalive {
            return Err(format!(
                "the job lease poll ({} ms) is shorter than its keepalive ({} ms)",
                millis(self.poll),
                millis(self.keepalive)
            ));
        }
        Ok(())
    }

    /// The server's bound on one statement, and on one lock wait, of the lease
    /// session: four fifths of the keepalive. The server ends a slow statement
    /// with an error, which keeps the session and its leases, before the
    /// client's own bound ([`LeaseSettings::keepalive`]) gives the session up.
    /// A control operation that sets its own bound (`SET LOCAL`) replaces
    /// this one inside its transaction.
    fn statement_timeout(&self) -> Duration {
        (self.keepalive * 4 / 5).max(Duration::from_millis(1))
    }

    /// How long the server lets the session sit in an open transaction: three
    /// keepalives. A control operation that failed leaves its transaction
    /// aborted until the rollback sent after it; the keeper runs once per
    /// keepalive plus the length of its pass, so the bound has to clear two of
    /// them. Past it the server ends the backend and its locks with it, which
    /// frees the leases of a process that stalled inside a transaction.
    fn idle_in_transaction_timeout(&self) -> Duration {
        self.keepalive * 3
    }

    /// The session's TCP keepalives (idle, interval, count), from the
    /// keepalive: 5 s, 2 s and 3 probes at the default.
    fn tcp_keepalives(&self) -> (u64, u64, u64) {
        let idle = self.keepalive.as_secs() + u64::from(self.keepalive.subsec_nanos() > 0);
        let idle = idle.max(1);
        (idle, (idle * 2 / 5).max(1), 3)
    }

    /// How long a job standing by waits before it asks for the lease `name`
    /// again: [`LeaseSettings::poll`] plus up to a quarter of it, so standby
    /// processes started together do not ask in lockstep.
    pub fn standby_wait(&self, name: &str) -> Duration {
        self.poll + first_fire_jitter(name, self.poll / 4)
    }
}

/// `JOB_LEASE_KEEPALIVE_MS` when unset.
pub const DEFAULT_LEASE_KEEPALIVE_MS: u64 = 5000;
/// `JOB_LEASE_POLL_MS` when unset.
pub const DEFAULT_LEASE_POLL_MS: u64 = 15000;
/// The shortest keepalive a process may configure. Control operations bound
/// their own transactions at 2 s (`SET LOCAL statement_timeout`), which
/// replaces the session's bound inside them: the client's bound, the
/// keepalive, must stay above that, or it would fire first and lose every
/// lease.
pub const MIN_LEASE_KEEPALIVE_MS: u64 = 3000;

impl Default for LeaseSettings {
    fn default() -> Self {
        Self {
            namespace: "catalyst".to_string(),
            poll: Duration::from_millis(DEFAULT_LEASE_POLL_MS),
            keepalive: Duration::from_millis(DEFAULT_LEASE_KEEPALIVE_MS),
        }
    }
}

/// The `pg_locks` condition, on alias `l`, that holds while a session holds
/// lease `$name` of namespace `$namespace` (SQL expressions) in this
/// database, as [`Leases`] takes it.
#[macro_export]
macro_rules! lease_lock_held {
    ($namespace:literal, $name:literal) => {
        concat!(
            "l.locktype = 'advisory' AND l.granted AND l.objsubid = 2 \
             AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
             AND l.classid = hashtext(",
            $namespace,
            ")::oid AND l.objid = hashtext(",
            $name,
            ")::oid"
        )
    };
}

/// This process's fleet-wide leases: one dedicated Postgres session holding
/// a `pg_try_advisory_lock(hashtext(namespace), hashtext(name))` per job it
/// runs. The session is opened on first use, detached from the pool (one
/// connection beside the pool's), and its TCP keepalives are short, so a
/// backend whose client died releases the locks within seconds. Losing the
/// session (a failed or slow keepalive) cancels every holder's `lost` token
/// and forgets the leases; the next acquire reconnects. Every statement on the
/// session runs under [`LeaseSettings::keepalive`], and one that overruns it
/// counts as a lost session: a connection that went silent never stalls the
/// keeper. The server bounds each statement a little sooner
/// ([`LeaseSettings::statement_timeout`]) and answers a slow one with an
/// error, which keeps the session.
///
/// The locks belong to one backend, so the session needs a direct connection
/// or a pooler in session mode. Each keeper pass reads the backend's pid and
/// its granted locks: a pid that changed (a pooler that moves statements
/// between backends) or a missing lock loses every lease.
///
/// The lock key of a name is `hashtext(name)`, 32 bits. Two names with one
/// key would hold one lock, so a name whose key another name already used, in
/// this process or in `ops.job_lease_fence`, is refused
/// ([`LeaseNameCollision`]).
///
/// Taking a lease claims its next generation in `ops.job_lease_fence` on this
/// session ([`Fence`]); a lease whose claim fails is not taken.
pub struct Leases {
    pool: PgPool,
    settings: LeaseSettings,
    conn: tokio::sync::Mutex<Option<PgConnection>>,
    /// Set when the keeper gave held leases up because another call held the
    /// session past the keepalive: the next call to take the session drops it,
    /// so no lock taken on it survives the leases this process forgot.
    conn_stale: std::sync::atomic::AtomicBool,
    /// Runs once between the keeper forgetting the leases of a busy session
    /// and marking it stale, so a test can take a lease in that window.
    #[cfg(test)]
    between_lose_and_mark: Mutex<Option<std::pin::Pin<Box<dyn Future<Output = ()> + Send>>>>,
    held: Mutex<HashMap<String, Holding>>,
    /// Dropped guards' leases the keeper unlocks: (name, acquisition).
    pending_release: Mutex<Vec<(String, u64)>>,
    /// The name this process first asked each lock key for.
    keys: Mutex<HashMap<i32, String>>,
    /// Why the leases were last lost, for the jobs that held them.
    last_loss: Mutex<Option<String>>,
    /// Whether an acquisition claims a generation ([`Leases::unfenced`]).
    fenced: bool,
}

/// Two lease names with one lock key (`hashtext`): they would share one
/// advisory lock, so neither may run under it. Rename one of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseNameCollision {
    pub name: String,
    pub other: String,
    pub key: i32,
}

impl std::fmt::Display for LeaseNameCollision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "lease names {:?} and {:?} share the lock key {}; rename one of them",
            self.name, self.other, self.key
        )
    }
}

impl std::error::Error for LeaseNameCollision {}

/// The lease session is not one backend: a pooler in transaction mode moved
/// its statements, so no advisory lock taken on it is held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseSessionMoved;

impl std::fmt::Display for LeaseSessionMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(SESSION_MOVED)
    }
}

impl std::error::Error for LeaseSessionMoved {}

const SESSION_MOVED: &str = "the lease session moved to another backend: job leases need a direct \
     connection or a pooler in session mode";

/// One held lease: its loss token and the acquisition that took it. Every
/// release and control operation names the acquisition, so one that ended
/// never touches the same name taken again.
struct Holding {
    _metric: instrumentation::HeldLease,
    lost: CancellationToken,
    acquisition: u64,
    backend_pid: i32,
    backend_started_at: Option<String>,
    namespace_hash: i32,
    name_hash: i32,
    generation: i64,
}

/// Sampled lease identity for diagnostics. It never authorizes work.
#[derive(Debug, Clone)]
pub struct LeaseObservation {
    pub name: String,
    pub acquisition: u64,
    pub backend_pid: i32,
    pub backend_started_at: Option<String>,
    pub namespace_hash: i32,
    pub name_hash: i32,
    /// The fencing generation this acquisition claimed.
    pub generation: i64,
}

/// Whether `err` ended the session. A statement the database refused with
/// severity ERROR (a lock or statement timeout, a deadlock, a constraint)
/// leaves it working. FATAL or PANIC ends the backend, and its advisory
/// locks with it, as does every error that is not the database's answer.
fn session_ended(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => db
            .try_downcast_ref::<sqlx::postgres::PgDatabaseError>()
            .is_none_or(|pg| pg.severity() != sqlx::postgres::PgSeverity::Error),
        _ => true,
    }
}

/// A held lease: dropped without [`LeaseGuard::release`] (a panicking job),
/// the keeper unlocks it on its next pass.
pub struct LeaseGuard {
    leases: Arc<Leases>,
    name: String,
    lost: CancellationToken,
    acquisition: u64,
    fence: Fence,
    released: bool,
}

impl LeaseGuard {
    /// Cancelled when the lease connection was lost while this lease was held.
    pub fn lost(&self) -> &CancellationToken {
        &self.lost
    }

    /// This acquisition's fencing generation.
    pub fn fence(&self) -> &Fence {
        &self.fence
    }

    /// This acquisition's control, as a leased job body gets it
    /// ([`JobContext::lease`]), for work that holds the lease itself.
    pub fn control(&self) -> LeaseControl {
        LeaseControl::of(self)
    }

    /// Runs a bounded control operation on the session that actually holds this lease.
    /// A local liveness check followed by an unrelated pooled write cannot provide this fence.
    pub async fn with_connection<T, F>(&self, operation: F) -> sqlx::Result<T>
    where
        T: Send,
        F: for<'connection> FnOnce(
                &'connection mut PgConnection,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = sqlx::Result<T>> + Send + 'connection>,
            > + Send,
    {
        self.leases
            .with_held_connection(
                &self.name,
                self.acquisition,
                &self.lost,
                self.released,
                operation,
            )
            .await
    }

    pub async fn release(mut self) {
        self.released = true;
        self.leases.release(&self.name, self.acquisition).await;
    }
}

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        if !self.released && !self.lost.is_cancelled() {
            self.leases
                .pending_release
                .lock()
                .push((self.name.clone(), self.acquisition));
        }
    }
}

impl Leases {
    /// Runs `operation` on the session that holds the lease `name`, unless
    /// that acquisition was released, lost or no longer holds it. A statement
    /// the database refused is returned with the session kept; any failure
    /// that ends the session ([`session_ended`]), the keepalive bound
    /// included, drops it, and every lease on it is lost at once.
    async fn with_held_connection<T, F>(
        &self,
        name: &str,
        acquisition: u64,
        lost: &CancellationToken,
        released: bool,
        operation: F,
    ) -> sqlx::Result<T>
    where
        T: Send,
        F: for<'connection> FnOnce(
                &'connection mut PgConnection,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = sqlx::Result<T>> + Send + 'connection>,
            > + Send,
    {
        let mut slot = self.conn.lock().await;
        let current = self
            .held
            .lock()
            .get(name)
            .is_some_and(|h| h.acquisition == acquisition);
        if released || lost.is_cancelled() || !current {
            return Err(sqlx::Error::PoolClosed);
        }
        let Some(connection) = slot.as_mut() else {
            return Err(sqlx::Error::PoolClosed);
        };
        // Bounded like every statement on the session, so a partitioned
        // socket never holds the session mutex past the keepalive.
        let result = self.bounded(operation(connection)).await;
        match &result {
            Err(err) if session_ended(err) => {
                *slot = None;
                self.lose_all("a lease-held control operation failed");
            }
            // A failed statement inside the operation's transaction leaves it
            // aborted, and dropping the transaction only queues its rollback
            // for the next statement. Sent now, the session does not sit in a
            // transaction until the server's idle-in-transaction bound ends
            // it, and the locks with it. Outside a transaction it is a no-op.
            Err(_) => {
                let rolled_back = self
                    .bounded(sqlx::query("ROLLBACK").execute(&mut *connection))
                    .await;
                if rolled_back.is_err() {
                    *slot = None;
                    self.lose_all("the lease connection failed after a control operation");
                }
            }
            Ok(_) => {}
        }
        result
    }

    pub fn new(pool: PgPool, settings: LeaseSettings) -> Self {
        Self {
            pool,
            settings,
            conn: tokio::sync::Mutex::new(None),
            conn_stale: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            between_lose_and_mark: Mutex::new(None),
            held: Mutex::new(HashMap::new()),
            pending_release: Mutex::new(Vec::new()),
            keys: Mutex::new(HashMap::new()),
            last_loss: Mutex::new(None),
            fenced: true,
        }
    }

    /// Leases that claim no generation and write no table: for a holder that
    /// fences its work with a record of its own (the Pulse generation row).
    /// Their [`Fence`] is at generation 0, which no check accepts.
    pub fn unfenced(pool: PgPool, settings: LeaseSettings) -> Self {
        Self {
            fenced: false,
            ..Self::new(pool, settings)
        }
    }

    /// Why this process last lost its leases, if it did.
    pub fn last_loss(&self) -> Option<String> {
        self.last_loss.lock().clone()
    }

    pub fn settings(&self) -> &LeaseSettings {
        &self.settings
    }

    pub fn held_count(&self) -> usize {
        self.held.lock().len()
    }

    /// The names this process holds, sorted.
    pub fn held(&self) -> Vec<String> {
        let mut names: Vec<String> = self.held.lock().keys().cloned().collect();
        names.sort();
        names
    }

    /// Copies identities captured on acquisition without waiting for the lease session.
    pub fn observations(&self) -> Vec<LeaseObservation> {
        self.held
            .lock()
            .iter()
            .map(|(name, holding)| LeaseObservation {
                name: name.clone(),
                acquisition: holding.acquisition,
                backend_pid: holding.backend_pid,
                backend_started_at: holding.backend_started_at.clone(),
                namespace_hash: holding.namespace_hash,
                name_hash: holding.name_hash,
                generation: holding.generation,
            })
            .collect()
    }

    /// The lease session, dropped (losing every lease) first if the keeper
    /// marked it stale.
    async fn session(&self) -> tokio::sync::MutexGuard<'_, Option<PgConnection>> {
        let mut slot = self.conn.lock().await;
        if self
            .conn_stale
            .swap(false, std::sync::atomic::Ordering::SeqCst)
            && slot.take().is_some()
        {
            self.lose_all("the lease connection was given up while busy");
        }
        slot
    }

    /// `statement` under the keepalive bound; overrunning it is an error, so
    /// the caller drops the session as it does on any failure.
    async fn bounded<T>(
        &self,
        statement: impl Future<Output = sqlx::Result<T>>,
    ) -> sqlx::Result<T> {
        tokio::time::timeout(self.settings.keepalive, statement)
            .await
            .unwrap_or_else(|_| {
                Err(sqlx::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "the lease statement outlasted the keepalive",
                )))
            })
    }

    async fn connect(&self) -> sqlx::Result<PgConnection> {
        let mut conn = self.bounded(self.pool.acquire()).await?.detach();
        let (idle, interval, count) = self.settings.tcp_keepalives();
        let statement = millis(self.settings.statement_timeout());
        for setting in [
            format!("SET tcp_keepalives_idle = {idle}"),
            format!("SET tcp_keepalives_interval = {interval}"),
            format!("SET tcp_keepalives_count = {count}"),
            format!("SET statement_timeout = {statement}"),
            format!("SET lock_timeout = {statement}"),
            format!(
                "SET idle_in_transaction_session_timeout = {}",
                millis(self.settings.idle_in_transaction_timeout())
            ),
        ] {
            self.bounded(sqlx::query(sqlx::AssertSqlSafe(setting)).execute(&mut conn))
                .await?;
        }
        // Two statements of one session run on one backend. A pooler in
        // transaction mode may answer them from two, and then no lock taken
        // here would be held.
        let mut pids = [0i32; 2];
        for pid in &mut pids {
            *pid = self
                .bounded(sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&mut conn))
                .await?;
        }
        if pids[0] != pids[1] {
            instrumentation::session_fault("backend_changed");
            return Err(sqlx::Error::Configuration(Box::new(LeaseSessionMoved)));
        }
        Ok(conn)
    }

    /// Takes the lease `name` if no session holds it: `Ok(None)` while
    /// another process (or another job of this one) holds it.
    pub async fn try_acquire(self: &Arc<Self>, name: &str) -> sqlx::Result<Option<LeaseGuard>> {
        if self.held.lock().contains_key(name) {
            return Ok(None);
        }
        let mut slot = self.session().await;
        // Again under the session mutex: the advisory lock is reentrant on
        // one session, so two calls that both passed the check above would
        // both take it, and one release would leave it held.
        if self.held.lock().contains_key(name) {
            return Ok(None);
        }
        if slot.is_none() {
            *slot = Some(self.connect().await?);
        }
        let conn = slot.as_mut().expect("connected above");
        let taken: Result<(bool, i32, Option<String>, i32, i32), sqlx::Error> = self
            .bounded(
                sqlx::query_as("SELECT pg_try_advisory_lock(hashtext($1), hashtext($2)), pg_backend_pid(), \
                    (SELECT backend_start::text FROM pg_stat_activity WHERE pid = pg_backend_pid()), hashtext($1), hashtext($2)")
                    .bind(&self.settings.namespace)
                    .bind(name)
                    .fetch_one(&mut *conn),
            )
            .await;
        if let Ok((locked, _, _, _, key)) = &taken
            && let Some(other) = self.key_of_another(name, *key)
        {
            // The lock is reentrant on this session: give back the one this
            // call took, so the other name's hold is counted once.
            if *locked {
                let unlocked = self
                    .bounded(
                        sqlx::query("SELECT pg_advisory_unlock(hashtext($1), hashtext($2))")
                            .bind(&self.settings.namespace)
                            .bind(name)
                            .execute(&mut *conn),
                    )
                    .await;
                if unlocked.is_err() {
                    *slot = None;
                    self.lose_all("the lease connection failed while releasing");
                }
            }
            return Err(sqlx::Error::Configuration(Box::new(LeaseNameCollision {
                name: name.to_string(),
                other,
                key: *key,
            })));
        }
        match taken {
            Ok((true, backend_pid, backend_started_at, namespace_hash, name_hash)) => {
                // No lease without a generation: the claim is what fences
                // the previous holder's transactions.
                let claimed = if self.fenced {
                    self.bounded(self.claim(conn, name)).await
                } else {
                    Ok(0)
                };
                let generation = match claimed {
                    Ok(generation) => generation,
                    Err(err) => {
                        let ended = session_ended(&err)
                            || self
                                .bounded(
                                    sqlx::query(
                                        "SELECT pg_advisory_unlock(hashtext($1), hashtext($2))",
                                    )
                                    .bind(&self.settings.namespace)
                                    .bind(name)
                                    .execute(&mut *conn),
                                )
                                .await
                                .is_err();
                        if ended {
                            *slot = None;
                            self.lose_all("the lease connection failed while claiming");
                        }
                        return Err(err);
                    }
                };
                let fence = Fence {
                    namespace: Arc::from(self.settings.namespace.as_str()),
                    name: Arc::from(name),
                    generation,
                };
                let lost = CancellationToken::new();
                let acquisition =
                    LEASE_ACQUISITIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                self.held.lock().insert(
                    name.to_string(),
                    Holding {
                        _metric: instrumentation::HeldLease::new(),
                        lost: lost.clone(),
                        acquisition,
                        backend_pid,
                        backend_started_at,
                        namespace_hash,
                        name_hash,
                        generation,
                    },
                );
                Ok(Some(LeaseGuard {
                    leases: self.clone(),
                    name: name.to_string(),
                    lost,
                    acquisition,
                    fence,
                    released: false,
                }))
            }
            Ok((false, _, _, _, _)) => Ok(None),
            Err(err) => {
                *slot = None;
                self.lose_all("the lease connection failed while acquiring");
                Err(err)
            }
        }
    }

    /// Raises the generation of `name` on the lease session, which holds its
    /// lock. The statement waits, up to the session's lock timeout, for the
    /// transactions of the previous holder that already passed their check
    /// ([`Fence::check`]); once it commits, none of that holder's commits. A
    /// name whose lock key another name of the namespace claimed is refused
    /// ([`LeaseNameCollision`]).
    async fn claim(&self, conn: &mut PgConnection, name: &str) -> sqlx::Result<i64> {
        let claimed = sqlx::query_scalar(
            "INSERT INTO ops.job_lease_fence (namespace, name, name_hash, generation, backend_pid) \
             VALUES ($1, $2, hashtext($2), 1, pg_backend_pid()) \
             ON CONFLICT (namespace, name) DO UPDATE SET \
               generation = ops.job_lease_fence.generation + 1, \
               backend_pid = EXCLUDED.backend_pid, \
               claimed_at = timezone('UTC', clock_timestamp()) \
             RETURNING generation",
        )
        .bind(&self.settings.namespace)
        .bind(name)
        .fetch_one(&mut *conn)
        .await;
        match claimed {
            Err(sqlx::Error::Database(db))
                if db.constraint() == Some("job_lease_fence_one_name_per_lock_key") =>
            {
                let (other, key): (String, i32) = sqlx::query_as(
                    "SELECT name, name_hash FROM ops.job_lease_fence \
                     WHERE namespace = $1 AND name_hash = hashtext($2)",
                )
                .bind(&self.settings.namespace)
                .bind(name)
                .fetch_one(&mut *conn)
                .await?;
                Err(sqlx::Error::Configuration(Box::new(LeaseNameCollision {
                    name: name.to_string(),
                    other,
                    key,
                })))
            }
            other => other,
        }
    }

    /// Records `key` as `name`'s lock key; `Some(other)` when this process
    /// already asked for that key under another name.
    fn key_of_another(&self, name: &str, key: i32) -> Option<String> {
        let mut keys = self.keys.lock();
        match keys.get(&key) {
            Some(known) if known != name => Some(known.clone()),
            Some(_) => None,
            None => {
                keys.insert(key, name.to_string());
                None
            }
        }
    }

    /// The names of `names` that share a lock key, each pair once: what
    /// [`Jobs::verify_lease_names`] refuses at startup.
    pub async fn name_collisions(&self, names: &[String]) -> sqlx::Result<Vec<LeaseNameCollision>> {
        let keyed: Vec<(String, i32)> = sqlx::query_as(
            "SELECT n, hashtext(n) FROM (SELECT DISTINCT n FROM unnest($1::text[]) AS n) names ORDER BY n",
        )
        .bind(names)
        .fetch_all(&self.pool)
        .await?;
        let mut first: HashMap<i32, String> = HashMap::new();
        let mut collisions = Vec::new();
        for (name, key) in keyed {
            match first.get(&key) {
                Some(other) => collisions.push(LeaseNameCollision {
                    name,
                    other: other.clone(),
                    key,
                }),
                None => {
                    first.insert(key, name);
                }
            }
        }
        Ok(collisions)
    }

    /// Forgets and unlocks `name` when `acquisition` still holds it, and
    /// cancels that acquisition's token, so no control of it runs again. A
    /// name a newer acquisition holds is left alone.
    fn forget(&self, name: &str, acquisition: u64) -> bool {
        let mut held = self.held.lock();
        if held.get(name).is_none_or(|h| h.acquisition != acquisition) {
            return false;
        }
        if let Some(holding) = held.remove(name) {
            holding.lost.cancel();
        }
        true
    }

    async fn release(&self, name: &str, acquisition: u64) {
        let mut slot = self.session().await;
        if !self.forget(name, acquisition) {
            return;
        }
        if let Some(conn) = slot.as_mut() {
            let unlocked = self
                .bounded(
                    sqlx::query("SELECT pg_advisory_unlock(hashtext($1), hashtext($2))")
                        .bind(&self.settings.namespace)
                        .bind(name)
                        .execute(&mut *conn),
                )
                .await;
            if let Err(err) = unlocked {
                tracing::warn!(lease = %name, error = %err, "releasing the lease failed; dropping the lease connection");
                *slot = None;
                self.lose_all("the lease connection failed while releasing");
            }
        }
    }

    /// Cancels and forgets every held lease; `true` when there was one.
    fn lose_all(&self, why: &str) -> bool {
        let held: Vec<(String, Holding)> = self.held.lock().drain().collect();
        if !held.is_empty() {
            tracing::warn!(leases = ?held.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), "{why}: every lease of this process is lost");
        }
        let any = !held.is_empty();
        if any {
            *self.last_loss.lock() = Some(why.to_string());
        }
        for (_, holding) in held {
            holding.lost.cancel();
        }
        self.pending_release.lock().clear();
        any
    }

    /// One keeper pass: unlocks leases whose guards were dropped, then proves
    /// with one bounded statement that the session is the backend that took
    /// the leases and still holds each lock. A session another call holds
    /// past the keepalive counts as lost.
    pub async fn keepalive_once(&self) {
        let Ok(mut slot) = tokio::time::timeout(self.settings.keepalive, self.session()).await
        else {
            // Forget the leases first, then mark the session: a lock taken in
            // between is on the session the mark drops. A session that held
            // no lease (one still connecting) is kept.
            if self.lose_all("the lease connection is busy past the keepalive") {
                #[cfg(test)]
                let hook = self.between_lose_and_mark.lock().take();
                #[cfg(test)]
                if let Some(hook) = hook {
                    hook.await;
                }
                self.conn_stale
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            return;
        };
        let Some(conn) = slot.as_mut() else {
            if self.held_count() > 0 {
                self.lose_all("no lease connection");
            }
            return;
        };
        let pending: Vec<(String, u64)> = std::mem::take(&mut *self.pending_release.lock());
        for (name, acquisition) in pending {
            if !self.forget(&name, acquisition) {
                continue;
            }
            let unlocked = self
                .bounded(
                    sqlx::query("SELECT pg_advisory_unlock(hashtext($1), hashtext($2))")
                        .bind(&self.settings.namespace)
                        .bind(&name)
                        .execute(&mut *conn),
                )
                .await;
            if let Err(err) = unlocked {
                tracing::warn!(lease = %name, error = %err, "releasing a dropped lease failed");
                *slot = None;
                self.lose_all("the lease connection failed while releasing");
                return;
            }
        }
        // Read under the session mutex, as every change of the locks is made.
        let (names, pids): (Vec<String>, Vec<i32>) = {
            let held = self.held.lock();
            (
                held.keys().cloned().collect(),
                held.values().map(|h| h.backend_pid).collect(),
            )
        };
        let alive: Result<sqlx::Result<(i32, i64)>, _> = tokio::time::timeout(
            self.settings.keepalive,
            sqlx::query_as(concat!(
                "SELECT pg_backend_pid(), (SELECT count(*) FROM unnest($2::text[]) AS n \
                 WHERE EXISTS (SELECT 1 FROM pg_locks l WHERE l.pid = pg_backend_pid() AND ",
                lease_lock_held!("$1", "n"),
                "))"
            ))
            .bind(&self.settings.namespace)
            .bind(&names)
            .fetch_one(&mut *conn),
        )
        .await;
        match alive {
            Ok(Ok((pid, _))) if pids.iter().any(|taken| *taken != pid) => {
                tracing::error!(backend_pid = pid, "{SESSION_MOVED}");
                instrumentation::session_fault("backend_changed");
                *slot = None;
                self.lose_all(SESSION_MOVED);
            }
            Ok(Ok((_, locks))) if usize::try_from(locks).ok() != Some(names.len()) => {
                tracing::error!(
                    held = names.len(),
                    granted = locks,
                    "the lease session no longer holds every lock it took"
                );
                instrumentation::session_fault("lock_missing");
                *slot = None;
                self.lose_all("the lease session no longer holds every lock it took");
            }
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::warn!(error = %err, "lease keepalive failed");
                *slot = None;
                self.lose_all("the lease connection failed its keepalive");
            }
            Err(_) => {
                tracing::warn!(
                    timeout_ms = millis(self.settings.keepalive),
                    "lease keepalive timed out"
                );
                *slot = None;
                self.lose_all("the lease connection timed out");
            }
        }
    }

    /// The Postgres backend pid of the lease session, if open (tests end it
    /// with `pg_terminate_backend`).
    pub async fn backend_pid(&self) -> Option<i32> {
        let mut slot = self.session().await;
        let conn = slot.as_mut()?;
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *conn)
            .await
            .ok()
    }

    async fn close(&self) {
        let conn = self.conn.lock().await.take();
        if let Some(conn) = conn {
            use sqlx::Connection;
            let _ = conn.close().await;
        }
        self.held.lock().clear();
    }
}

/// Timing of one [`Jobs::spawn_periodic`] loop.
#[derive(Clone, Debug)]
pub struct PeriodicCfg {
    /// Pause between the end of one pass and the start of the next.
    pub interval: Duration,
    /// Upper bound on a random delay added before the first pass.
    pub jitter: Duration,
    /// First pass immediately (after any jitter) instead of after one interval.
    pub run_on_start: bool,
    /// After a failed pass wait `interval`, then double per consecutive
    /// failure up to this cap; `None` keeps the plain interval.
    pub error_backoff_max: Option<Duration>,
}

impl PeriodicCfg {
    pub fn every(interval: Duration) -> Self {
        Self {
            interval,
            jitter: Duration::ZERO,
            run_on_start: true,
            error_backoff_max: None,
        }
    }

    pub fn with_jitter(mut self, jitter: Duration) -> Self {
        self.jitter = jitter;
        self
    }

    /// Hold the first pass back by one interval: for loops whose work is
    /// pointless until something else has happened.
    pub fn after_first_interval(mut self) -> Self {
        self.run_on_start = false;
        self
    }

    pub fn with_error_backoff(mut self, max: Duration) -> Self {
        self.error_backoff_max = Some(max);
        self
    }

    /// The delay before the first pass of the job `name`.
    pub fn first_delay(&self, name: &str) -> Duration {
        let jitter = first_fire_jitter(name, self.jitter);
        if self.run_on_start {
            jitter
        } else {
            self.interval + jitter
        }
    }

    /// The wait after `consecutive_failures` failed passes in a row.
    pub fn wait_after_failure(&self, consecutive_failures: u32) -> Duration {
        match self.error_backoff_max {
            None => self.interval,
            Some(max) => {
                let factor = 1u32 << consecutive_failures.saturating_sub(1).min(16);
                self.interval
                    .saturating_mul(factor)
                    .min(max)
                    .max(self.interval.min(max))
            }
        }
    }
}

/// False when the token fired first.
async fn sleep_or_cancel(cancel: &CancellationToken, wait: Duration) -> bool {
    if cancel.is_cancelled() {
        return false;
    }
    if wait.is_zero() {
        return true;
    }
    tokio::select! {
        _ = cancel.cancelled() => false,
        _ = tokio::time::sleep(wait) => true,
    }
}

/// Longest panic text kept, in bytes: it reaches stored errors and HTTP responses.
pub const PANIC_MESSAGE_MAX_BYTES: usize = 512;

/// Runs `fut`, returning a panic as its text, cut to [`PANIC_MESSAGE_MAX_BYTES`]. The caller
/// vouches that `fut` is unwind safe.
pub async fn catch_panic<F: Future>(fut: F) -> Result<F::Output, String> {
    std::panic::AssertUnwindSafe(fut)
        .catch_unwind()
        .await
        .map_err(|panic| capped(panic_message(panic.as_ref())))
}

fn capped(text: &str) -> String {
    if text.len() <= PANIC_MESSAGE_MAX_BYTES {
        return text.to_string();
    }
    let end = text.floor_char_boundary(PANIC_MESSAGE_MAX_BYTES);
    format!("{}…", &text[..end])
}

/// The text of a caught panic, or a placeholder for a non-string payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        s
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.as_str()
    } else {
        "non-string panic payload"
    }
}

/// Whole milliseconds for a log field, saturated.
fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn first_fire_jitter(name: &str, bound: Duration) -> Duration {
    let bound_nanos = u64::try_from(bound.as_nanos()).unwrap_or(u64::MAX);
    if bound_nanos == 0 {
        return Duration::ZERO;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let entropy = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "keeps the low 64 bits as entropy by design"
            )]
            let low = d.as_nanos() as u64;
            low
        })
        .unwrap_or(0);
    h ^= entropy.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    h = h.wrapping_mul(0x0000_0100_0000_01b3);
    h ^= h >> 33;
    Duration::from_nanos(h % bound_nanos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    #[tokio::test(start_paused = true)]
    async fn jobs_report_progress_and_stop_under_one_deadline() {
        let jobs = Jobs::new();
        let order = Arc::new(Mutex::new(Vec::new()));

        for name in ["first", "second"] {
            let order = order.clone();
            jobs.spawn(name, move |ctx| async move {
                ctx.progress(format!("{name} running"));
                ctx.cancel.cancelled().await;
                order.lock().push(name);
                Ok(())
            });
        }
        let stuck_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stuck_runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        jobs.spawn("stuck", {
            let (finished, runs) = (stuck_finished.clone(), stuck_runs.clone());
            move |_ctx| async move {
                loop {
                    runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    finished.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
        });
        jobs.spawn("broken", |_ctx| async move { anyhow::bail!("boom") });
        tokio::task::yield_now().await;

        let report = jobs.report();
        assert_eq!(report[0].progress.as_deref(), Some("first running"));
        assert_eq!(report[0].state, JobState::Running);
        let broken = report.iter().find(|r| r.name == "broken").unwrap();
        assert_eq!(broken.state, JobState::Failed);
        assert_eq!(broken.last_error.as_deref(), Some("boom"));

        let aborted = jobs.shutdown(Duration::from_millis(200)).await;
        assert_eq!(aborted, vec!["stuck".to_string()]);
        // Every job is cancelled at once; only the waits run in reverse start order.
        let mut stopped = order.lock().clone();
        stopped.sort();
        assert_eq!(stopped, vec!["first", "second"]);

        // Aborted means stopped, not detached: the straggler makes no further progress
        // over five of its virtual loop periods.
        let runs_at_shutdown = stuck_runs.load(std::sync::atomic::Ordering::SeqCst);
        stuck_finished.store(false, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            stuck_runs.load(std::sync::atomic::Ordering::SeqCst),
            runs_at_shutdown
        );
        assert!(!stuck_finished.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_panicking_job_is_reported_not_propagated() {
        let jobs = Jobs::new();
        jobs.spawn("panics", |_ctx| async move {
            panic!("kaboom");
        });
        tokio::task::yield_now().await;
        let report = jobs.report();
        assert_eq!(report[0].state, JobState::Failed);
        assert_eq!(report[0].last_error.as_deref(), Some("panic: kaboom"));
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[tokio::test]
    async fn a_caught_panic_returns_its_text_and_a_value_passes_through() {
        assert_eq!(catch_panic(async { 7 }).await, Ok(7));
        let caught = catch_panic(async { panic!("kaboom {}", 1) }).await;
        assert_eq!(caught, Err::<(), _>("kaboom 1".to_string()));
        let caught = catch_panic(async { std::panic::panic_any(7u8) }).await;
        assert_eq!(caught, Err::<(), _>("non-string panic payload".to_string()));
    }

    #[tokio::test]
    async fn a_long_panic_text_is_cut_on_a_char_boundary() {
        // 'é' is two bytes, so the limit falls inside one.
        let text = format!("a{}", "é".repeat(PANIC_MESSAGE_MAX_BYTES));
        let caught = catch_panic(async move { panic!("{text}") })
            .await
            .unwrap_err();
        let kept = caught.strip_suffix('…').expect("marked as cut");
        assert_eq!(kept.len(), PANIC_MESSAGE_MAX_BYTES - 1);
        assert!(kept.starts_with("aé"));
    }

    type Stamps = UnboundedReceiver<tokio::time::Instant>;

    fn stamping(jobs: &Jobs, cfg: PeriodicCfg, work: Duration) -> Stamps {
        let (tx, rx) = unbounded_channel();
        jobs.spawn_periodic("stamp", cfg, move |_ctx| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(tokio::time::Instant::now());
                tokio::time::sleep(work).await;
                Ok(())
            }
        });
        rx
    }

    async fn gaps(rx: &mut Stamps, n: usize) -> Vec<Duration> {
        let mut stamps = Vec::new();
        for _ in 0..n {
            stamps.push(rx.recv().await.expect("the loop must keep firing"));
        }
        stamps.windows(2).map(|w| w[1] - w[0]).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn aligned_periodic_jobs_rejoin_the_schedule_after_a_slow_pass() {
        let jobs = Jobs::new();
        let (tx, mut rx) = unbounded_channel();
        let start = tokio::time::Instant::now();
        let interval = Duration::from_secs(5);
        for (name, delay) in [("slow", Duration::from_secs(7)), ("fast", Duration::ZERO)] {
            let tx = tx.clone();
            let mut first = true;
            jobs.spawn_periodic_at(name, start, interval, move |_| {
                let tx = tx.clone();
                let slow = std::mem::take(&mut first);
                async move {
                    tx.send((name, start.elapsed())).unwrap();
                    if slow {
                        tokio::time::sleep(delay).await;
                    }
                    Ok(())
                }
            });
        }
        let mut aligned = Vec::new();
        for _ in 0..6 {
            let (name, elapsed) = rx.recv().await.unwrap();
            if elapsed == 2 * interval {
                aligned.push(name);
            }
        }
        aligned.sort_unstable();
        assert_eq!(aligned, ["fast", "slow"]);
        jobs.shutdown(Duration::from_secs(1)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn periodic_sleeps_the_interval_after_each_pass() {
        let jobs = Jobs::new();
        let start = tokio::time::Instant::now();
        let mut rx = stamping(
            &jobs,
            PeriodicCfg::every(Duration::from_secs(10)),
            Duration::from_secs(3),
        );
        assert_eq!(
            rx.recv().await.unwrap() - start,
            Duration::ZERO,
            "first pass is immediate"
        );
        let g = gaps(&mut rx, 3).await;
        assert!(g.iter().all(|g| *g == Duration::from_secs(13)), "{g:?}");
        let report = jobs.report();
        assert_eq!(report[0].state, JobState::Running);
        assert!(
            report[0]
                .progress
                .as_deref()
                .unwrap()
                .contains("ok in 3000 ms"),
            "{report:?}"
        );
        // The pass body does not watch the token; shutdown waits for it to finish.
        assert!(jobs.shutdown(Duration::from_secs(5)).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn periodic_after_first_interval_and_jitter_delay_the_first_pass() {
        let jobs = Jobs::new();
        let start = tokio::time::Instant::now();
        let mut rx = stamping(
            &jobs,
            PeriodicCfg::every(Duration::from_secs(60)).after_first_interval(),
            Duration::ZERO,
        );
        assert_eq!(rx.recv().await.unwrap() - start, Duration::from_secs(60));

        let start = tokio::time::Instant::now();
        let mut rx = stamping(
            &jobs,
            PeriodicCfg::every(Duration::from_secs(60)).with_jitter(Duration::from_secs(30)),
            Duration::ZERO,
        );
        let first = rx.recv().await.unwrap() - start;
        assert!(
            first < Duration::from_secs(30),
            "jitter stays under its bound: {first:?}"
        );
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    async fn passes_reach(jobs: &Jobs, name: &str, n: u64) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while jobs
            .report()
            .iter()
            .find(|j| j.name == name)
            .map_or(0, |j| j.passes)
            < n
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{name} did not reach {n} pass(es) within a virtual second: {:?}",
                jobs.report()
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// `with_first_pass_now`: neither the first interval nor the jitter holds
    /// back a periodic job (plain, scoped or leased), and every pass, failed
    /// or not, counts in the report.
    #[tokio::test(start_paused = true)]
    async fn first_pass_now_runs_every_periodic_job_at_once_and_counts_its_passes() {
        let jobs = Jobs::new().with_first_pass_now(true);
        let slow = || {
            PeriodicCfg::every(Duration::from_secs(3600))
                .after_first_interval()
                .with_jitter(Duration::from_secs(600))
        };
        let start = tokio::time::Instant::now();
        let mut rx = stamping(&jobs, slow(), Duration::ZERO);
        assert_eq!(rx.recv().await.unwrap() - start, Duration::ZERO);
        jobs.spawn_periodic("fails", slow(), |_ctx| async {
            anyhow::bail!("upstream down")
        });
        jobs.spawn_periodic_leased("leased", slow(), |_ctx| async { Ok(()) });
        let parent_ctx = JobContext {
            cancel: jobs.root_token().child_token(),
            trace: Arc::default(),
            name: Arc::from("parent"),
            lease: None,
        };
        jobs.spawn_periodic_scoped(&parent_ctx, "scoped", slow(), |_ctx| async { Ok(()) });
        for name in ["stamp", "fails", "leased", "scoped"] {
            passes_reach(&jobs, name, 1).await;
        }
        let report = jobs.report();
        let fails = report.iter().find(|j| j.name == "fails").unwrap();
        assert_eq!(fails.passes, 1);
        assert_eq!(fails.last_error.as_deref(), Some("pass 1: upstream down"));
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());

        // Without it the same schedule waits out the first interval.
        let jobs = Jobs::new();
        jobs.spawn_periodic("held", slow(), |_ctx| async { Ok(()) });
        tokio::time::sleep(Duration::from_secs(3599)).await;
        assert_eq!(jobs.report()[0].passes, 0);
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[tokio::test]
    async fn a_hand_rolled_loop_counts_its_passes() {
        let jobs = Jobs::new();
        let (tx, mut rx) = unbounded_channel();
        jobs.spawn("loop", move |ctx| async move {
            ctx.pass_done();
            ctx.pass_done();
            let _ = tx.send(());
            ctx.cancel.cancelled().await;
            Ok(())
        });
        rx.recv().await.unwrap();
        assert_eq!(jobs.report()[0].passes, 2);
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn leased_sweep_uses_its_success_delay_and_the_configured_error_delay() {
        let jobs = Jobs::new();
        let (tx, mut rx) = unbounded_channel();
        let mut passes = 0;
        jobs.spawn_periodic_leased_with_delay(
            "sweep",
            PeriodicCfg::every(Duration::from_secs(5)),
            move |_ctx| {
                passes += 1;
                tx.send(tokio::time::Instant::now()).unwrap();
                let result = match passes {
                    1 => Ok(Duration::from_secs(30)),
                    2 => Ok(Duration::from_secs(1)),
                    _ => Err(anyhow::anyhow!("database unavailable")),
                };
                std::future::ready(result)
            },
        );
        assert_eq!(gaps(&mut rx, 4).await, [30, 1, 5].map(Duration::from_secs));
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn periodic_failures_back_off_doubling_to_the_cap_and_reset_on_success() {
        let jobs = Jobs::new();
        let (tx, mut rx) = unbounded_channel();
        let passes = Arc::new(AtomicUsize::new(0));
        jobs.spawn_periodic(
            "flaky",
            PeriodicCfg::every(Duration::from_secs(10)).with_error_backoff(Duration::from_secs(35)),
            move |_ctx| {
                let tx = tx.clone();
                let passes = passes.clone();
                async move {
                    let n = passes.fetch_add(1, Ordering::SeqCst);
                    let _ = tx.send(tokio::time::Instant::now());
                    match n {
                        0..=3 => anyhow::bail!("upstream down"),
                        4 => Ok(()),
                        5 => panic!("pass explodes"),
                        _ => Ok(()),
                    }
                }
            },
        );
        let g = gaps(&mut rx, 8).await;
        let secs: Vec<u64> = g.iter().map(|d| d.as_secs()).collect();
        // 4 failures: 10, 20, 35 (capped); then success resets: 10; a panic: 10; ok: 10
        assert_eq!(secs, vec![10, 20, 35, 35, 10, 10, 10]);
        let report = jobs.report();
        assert_eq!(
            report[0].state,
            JobState::Running,
            "the loop survives failures and panics"
        );
        assert_eq!(
            report[0].last_error.as_deref(),
            Some("pass 6: panic: pass explodes")
        );
        assert!(jobs.shutdown(Duration::from_secs(1)).await.is_empty());
    }

    #[test]
    fn periodic_wait_ladder() {
        let cfg = PeriodicCfg::every(Duration::from_secs(10));
        assert_eq!(cfg.wait_after_failure(3), Duration::from_secs(10));
        let cfg = cfg.with_error_backoff(Duration::from_secs(50));
        assert_eq!(cfg.wait_after_failure(1), Duration::from_secs(10));
        assert_eq!(cfg.wait_after_failure(2), Duration::from_secs(20));
        assert_eq!(cfg.wait_after_failure(3), Duration::from_secs(40));
        assert_eq!(cfg.wait_after_failure(4), Duration::from_secs(50));
        assert_eq!(cfg.wait_after_failure(40), Duration::from_secs(50));
        let tiny_cap =
            PeriodicCfg::every(Duration::from_secs(10)).with_error_backoff(Duration::from_secs(2));
        assert_eq!(tiny_cap.wait_after_failure(1), Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn periodic_shutdown_interrupts_the_sleep_and_a_cancelled_start_runs_nothing() {
        let jobs = Jobs::new();
        let mut rx = stamping(
            &jobs,
            PeriodicCfg::every(Duration::from_secs(3600)),
            Duration::ZERO,
        );
        rx.recv().await.unwrap();
        assert!(
            jobs.shutdown(Duration::from_millis(100)).await.is_empty(),
            "the sleep must yield"
        );
        assert_eq!(jobs.report().len(), 0);

        let jobs = Jobs::new();
        jobs.root_token().cancel();
        let mut rx = stamping(
            &jobs,
            PeriodicCfg::every(Duration::from_secs(1)).with_jitter(Duration::from_secs(30)),
            Duration::ZERO,
        );
        assert!(jobs.shutdown(Duration::from_millis(100)).await.is_empty());
        assert!(rx.try_recv().is_err(), "no pass may have run");
    }

    #[test]
    fn jitter_is_bounded_and_zero_bound_is_immediate() {
        assert_eq!(first_fire_jitter("x", Duration::ZERO), Duration::ZERO);
        for name in ["a", "places-mirror", "events-mirror"] {
            assert!(first_fire_jitter(name, Duration::from_secs(10)) < Duration::from_secs(10));
        }
    }
}

/// The lease protocol against a real cluster (`CATALYST_TEST_DATABASE_URL`;
/// skipped without it): two registries on one namespace, a stopping holder,
/// a killed lease session, a process that stands its fleet jobs down.
#[cfg(test)]
mod lease_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn settings(namespace: &str) -> LeaseSettings {
        LeaseSettings {
            namespace: format!("test-{namespace}-{}", uuid::Uuid::new_v4().simple()),
            poll: Duration::from_millis(100),
            keepalive: Duration::from_secs(3),
        }
    }

    /// These tests do not wait for the keeper or a SQL timeout. Allow a cold
    /// connection time to open on a loaded runner, while bounding a stalled
    /// lease statement to 30 seconds.
    fn unhurried(namespace: &str) -> LeaseSettings {
        LeaseSettings {
            keepalive: Duration::from_secs(30),
            ..settings(namespace)
        }
    }

    async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !cond() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Clears the job's progress line, so the next one it writes is a new report.
    fn clear_progress(jobs: &Jobs, name: &str) {
        for job in jobs.jobs.lock().iter().filter(|j| j.name == name) {
            job.trace.lock().progress = None;
        }
    }

    fn progress_of(jobs: &Jobs, name: &str) -> Option<String> {
        jobs.report()
            .into_iter()
            .find(|j| j.name == name)
            .and_then(|j| j.progress)
    }

    fn state_of(jobs: &Jobs, name: &str) -> Option<JobState> {
        jobs.report()
            .into_iter()
            .find(|j| j.name == name)
            .map(|j| j.state)
    }

    /// A leased body that counts its runs and holds the lease until cancelled.
    fn holder(runs: Arc<AtomicUsize>) -> impl FnMut(JobContext) -> BoxFuture + Send + 'static {
        move |ctx: JobContext| {
            runs.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                ctx.cancel.cancelled().await;
                Ok(())
            })
        }
    }

    type BoxFuture = std::pin::Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send>>;

    #[tokio::test]
    async fn one_process_runs_a_fleet_job_and_the_other_stands_by_until_it_stops() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        // The lease-loss path is covered by the keeper tests below.
        let settings = unhurried("failover");
        let a = Jobs::with_leases(pool.clone(), settings.clone());
        let b = Jobs::with_leases(pool.clone(), settings.clone());
        let (runs_a, runs_b) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        a.spawn_leased("tick", holder(runs_a.clone()));
        wait_until("a holds the lease", || runs_a.load(Ordering::SeqCst) == 1).await;
        b.spawn_leased("tick", holder(runs_b.clone()));
        wait_until("b reports standby", || {
            state_of(&b, "tick") == Some(JobState::Standby)
        })
        .await;
        for _ in 0..3 {
            clear_progress(&b, "tick");
            wait_until("b polls the lease again and stays on standby", || {
                progress_of(&b, "tick").as_deref()
                    == Some("standby: another process holds the lease")
            })
            .await;
        }
        assert_eq!(
            runs_b.load(Ordering::SeqCst),
            0,
            "b ran while a held the lease"
        );
        assert_eq!(a.leases().unwrap().held(), vec!["tick".to_string()]);
        assert_eq!(b.leases().unwrap().held_count(), 0);

        let aborted = a.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
        wait_until("b takes over", || runs_b.load(Ordering::SeqCst) == 1).await;
        wait_until("b reports running", || {
            state_of(&b, "tick") == Some(JobState::Running)
        })
        .await;
        assert_eq!(b.leases().unwrap().held(), vec!["tick".to_string()]);
        let aborted = b.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    #[tokio::test]
    async fn a_killed_lease_session_cancels_the_holder_which_then_takes_the_lease_again() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = settings("killed");
        let jobs = Jobs::with_leases(pool.clone(), settings.clone());
        let runs = Arc::new(AtomicUsize::new(0));
        let cancelled = Arc::new(AtomicUsize::new(0));
        jobs.spawn_leased("tick", {
            let (runs, cancelled) = (runs.clone(), cancelled.clone());
            move |ctx: JobContext| {
                runs.fetch_add(1, Ordering::SeqCst);
                let cancelled = cancelled.clone();
                async move {
                    ctx.cancel.cancelled().await;
                    cancelled.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        });
        wait_until("first run", || runs.load(Ordering::SeqCst) == 1).await;
        let pid = jobs
            .leases()
            .unwrap()
            .backend_pid()
            .await
            .expect("the lease session is connected");
        let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(killed);
        wait_until("the body is cancelled", || {
            cancelled.load(Ordering::SeqCst) == 1
        })
        .await;
        wait_until("the lease is taken again", || {
            runs.load(Ordering::SeqCst) == 2
        })
        .await;
        let again = jobs.leases().unwrap().backend_pid().await.unwrap();
        assert_ne!(again, pid, "a fresh session carries the lease");
        assert_eq!(jobs.leases().unwrap().held(), vec!["tick".to_string()]);
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
        assert_eq!(cancelled.load(Ordering::SeqCst), 2);
    }

    /// An error the database answers to a control operation (here a lock
    /// timeout) fails only that operation: the session and every lease on it
    /// stay.
    #[tokio::test]
    async fn another_session_finds_a_held_lease_in_pg_locks_until_it_is_released() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("visible")));
        let guard = leases
            .try_acquire("sync")
            .await
            .unwrap()
            .expect("a free name");
        let pid = leases.backend_pid().await.expect("connected");
        let namespace = leases.settings().namespace.clone();
        let holder = || async {
            sqlx::query_scalar::<_, i32>(concat!(
                "SELECT l.pid FROM pg_locks l WHERE ",
                crate::lease_lock_held!("$1", "$2")
            ))
            .bind(&namespace)
            .bind("sync")
            .fetch_optional(&pool)
            .await
            .unwrap()
        };
        assert_eq!(holder().await, Some(pid));
        guard.release().await;
        assert_eq!(holder().await, None);
    }

    #[tokio::test]
    async fn a_database_error_in_a_control_operation_keeps_the_leases() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("dberror")));
        let guard = leases
            .try_acquire("name")
            .await
            .unwrap()
            .expect("a free name");
        let other = leases
            .try_acquire("other")
            .await
            .unwrap()
            .expect("a second lease");
        let pid = leases.backend_pid().await;
        let failed = LeaseControl::of(&guard)
            .with_connection(|conn| {
                Box::pin(async move { sqlx::query("SELECT 1/0").execute(conn).await.map(|_| ()) })
            })
            .await;
        assert!(
            matches!(failed, Err(sqlx::Error::Database(_))),
            "{failed:?}"
        );
        assert_eq!(leases.held(), vec!["name".to_string(), "other".to_string()]);
        assert_eq!(leases.backend_pid().await, pid, "the same session");
        guard.release().await;
        other.release().await;
    }

    /// FATAL ends the backend and its advisory locks with it: the control
    /// operation that met it cancels every lease of the session before it
    /// returns, with no keeper pass.
    #[tokio::test]
    async fn a_fatal_error_in_a_control_operation_loses_every_lease_at_once() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("fatal")));
        let guard = leases
            .try_acquire("name")
            .await
            .unwrap()
            .expect("a free name");
        let other = leases
            .try_acquire("other")
            .await
            .unwrap()
            .expect("a second lease");
        let failed = LeaseControl::of(&guard)
            .with_connection(|conn| {
                Box::pin(async move {
                    sqlx::query("SELECT pg_terminate_backend(pg_backend_pid())")
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await;
        let severity = match &failed {
            Err(sqlx::Error::Database(db)) => db
                .try_downcast_ref::<sqlx::postgres::PgDatabaseError>()
                .map(|pg| pg.severity()),
            _ => None,
        };
        assert_eq!(
            severity,
            Some(sqlx::postgres::PgSeverity::Fatal),
            "{failed:?}"
        );
        assert!(guard.lost().is_cancelled(), "the lease that ran it");
        assert!(
            other.lost().is_cancelled(),
            "the other lease of the session"
        );
        assert!(leases.held().is_empty());
    }

    /// A leased body gets its lease: control operations run on the session
    /// that holds it, and every acquisition carries its own number.
    #[tokio::test]
    async fn a_leased_body_runs_control_operations_on_the_lease_session() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let jobs = Jobs::with_leases(pool.clone(), settings("control"));
        let seen: Arc<Mutex<Vec<(u64, i32)>>> = Arc::default();
        let after_cancel: Arc<Mutex<Vec<bool>>> = Arc::default();
        jobs.spawn_leased("control", {
            let (seen, after_cancel) = (seen.clone(), after_cancel.clone());
            move |ctx: JobContext| {
                let (seen, after_cancel) = (seen.clone(), after_cancel.clone());
                async move {
                    let lease = ctx.lease().expect("a leased body has its lease").clone();
                    let pid: i32 = lease
                        .with_connection(|conn| {
                            Box::pin(async move {
                                sqlx::query_scalar("SELECT pg_backend_pid()")
                                    .fetch_one(conn)
                                    .await
                            })
                        })
                        .await
                        .expect("the lease session answers");
                    seen.lock().push((lease.acquisition(), pid));
                    ctx.cancel.cancelled().await;
                    let ran = lease
                        .with_connection(|conn| {
                            Box::pin(async move {
                                sqlx::query("SELECT 1").execute(conn).await.map(|_| ())
                            })
                        })
                        .await
                        .is_ok();
                    after_cancel.lock().push(ran);
                    Ok(())
                }
            }
        });
        wait_until("first acquisition", || seen.lock().len() == 1).await;
        let (first, pid) = seen.lock()[0];
        assert_eq!(
            Some(pid),
            jobs.leases().unwrap().backend_pid().await,
            "the operation ran on the session holding the lease"
        );
        let killed: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(killed);
        wait_until("second acquisition", || seen.lock().len() == 2).await;
        assert_eq!(
            after_cancel.lock().first(),
            Some(&false),
            "a lost lease runs no control operation"
        );
        let (second, pid2) = seen.lock()[1];
        assert!(second > first, "a new acquisition, a new number");
        assert_ne!(pid2, pid);
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    /// Two overlapping acquisitions of one name get one guard, and once it
    /// is released another session takes the name while the first session
    /// stays open (the advisory lock was taken once).
    #[tokio::test]
    async fn overlapping_acquisitions_of_one_name_get_one_guard() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("overlap");
        let leases = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let (first, second) = tokio::join!(leases.try_acquire("name"), leases.try_acquire("name"));
        let guards: Vec<LeaseGuard> = [first.unwrap(), second.unwrap()]
            .into_iter()
            .flatten()
            .collect();
        assert_eq!(guards.len(), 1, "exactly one guard");
        for guard in guards {
            guard.release().await;
        }
        assert!(
            leases.backend_pid().await.is_some(),
            "the first session stays open"
        );
        let other = Arc::new(Leases::new(pool.clone(), settings));
        let taken = other.try_acquire("name").await.unwrap();
        assert!(taken.is_some(), "another session takes the released name");
        taken.unwrap().release().await;
    }

    /// A control kept from an acquisition that was released normally never
    /// runs on the session once the same name is taken again, and a late
    /// release of that acquisition leaves the new one alone.
    #[tokio::test]
    async fn a_control_of_a_released_lease_never_runs_on_the_name_taken_again() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("released")));
        let a = leases
            .try_acquire("name")
            .await
            .unwrap()
            .expect("a free name");
        let control_a = LeaseControl::of(&a);
        a.release().await;
        let b = leases
            .try_acquire("name")
            .await
            .unwrap()
            .expect("free again after the release");
        let control_b = LeaseControl::of(&b);
        assert!(control_b.acquisition() > control_a.acquisition());
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let refused = control_a
            .with_connection({
                let ran = ran.clone();
                move |conn| {
                    ran.store(true, Ordering::SeqCst);
                    Box::pin(async move { sqlx::query("SELECT 1").execute(conn).await.map(|_| ()) })
                }
            })
            .await;
        assert!(refused.is_err());
        assert!(
            !ran.load(Ordering::SeqCst),
            "the released acquisition's operation never runs"
        );
        control_b
            .with_connection(|conn| {
                Box::pin(async move { sqlx::query("SELECT 1").execute(conn).await.map(|_| ()) })
            })
            .await
            .expect("the current acquisition's operation runs");
        leases
            .pending_release
            .lock()
            .push(("name".to_string(), control_a.acquisition()));
        leases.keepalive_once().await;
        assert_eq!(
            leases.held(),
            vec!["name".to_string()],
            "a late release leaves B's lease"
        );
        control_b
            .with_connection(|conn| {
                Box::pin(async move { sqlx::query("SELECT 1").execute(conn).await.map(|_| ()) })
            })
            .await
            .expect("B still holds it");
        b.release().await;
        assert!(leases.held().is_empty());
    }

    #[tokio::test]
    async fn a_process_without_fleet_jobs_stands_leased_jobs_down_and_leaves_the_lock_free() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = settings("stood-down");
        let replica = Jobs::with_leases(pool.clone(), settings.clone()).with_fleet_jobs(false);
        let runs = Arc::new(AtomicUsize::new(0));
        replica.spawn_leased("tick", holder(runs.clone()));
        wait_until("stood down", || {
            state_of(&replica, "tick") == Some(JobState::StoodDown)
        })
        .await;
        // A local (non-fleet) job on the same registry still runs.
        let local = Arc::new(AtomicUsize::new(0));
        replica.spawn("local", {
            let local = local.clone();
            move |ctx| async move {
                local.fetch_add(1, Ordering::SeqCst);
                ctx.cancel.cancelled().await;
                Ok(())
            }
        });
        wait_until("local runs", || local.load(Ordering::SeqCst) == 1).await;

        let leader = Jobs::with_leases(pool.clone(), settings.clone());
        let leader_runs = Arc::new(AtomicUsize::new(0));
        leader.spawn_leased("tick", holder(leader_runs.clone()));
        wait_until("the leader takes the lease", || {
            leader_runs.load(Ordering::SeqCst) == 1
        })
        .await;
        assert_eq!(runs.load(Ordering::SeqCst), 0);
        assert_eq!(replica.leases().unwrap().held_count(), 0);
        for jobs in [replica, leader] {
            let aborted = jobs.shutdown(Duration::from_secs(5)).await;
            assert!(aborted.is_empty(), "{aborted:?}");
        }
    }

    #[tokio::test]
    async fn a_failing_leased_body_releases_the_lease_and_retries_after_a_backoff() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("retry");
        let jobs = Jobs::with_leases(pool.clone(), settings.clone());
        let runs = Arc::new(AtomicUsize::new(0));
        jobs.spawn_leased("flaky", {
            let runs = runs.clone();
            move |ctx: JobContext| {
                let n = runs.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        anyhow::bail!("first pass fails");
                    }
                    ctx.cancel.cancelled().await;
                    Ok(())
                }
            }
        });
        wait_until("second run", || runs.load(Ordering::SeqCst) == 2).await;
        let report = jobs
            .report()
            .into_iter()
            .find(|j| j.name == "flaky")
            .unwrap();
        assert_eq!(report.state, JobState::Running);
        assert!(
            report
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("first pass fails"),
            "{report:?}"
        );
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    #[tokio::test]
    async fn a_panicking_leased_body_releases_the_lease_and_retries_after_a_backoff() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("panic");
        let jobs = Jobs::with_leases(pool.clone(), settings.clone());
        let runs = Arc::new(AtomicUsize::new(0));
        let starts = Arc::new(Mutex::new(Vec::new()));
        jobs.spawn_leased("panicky", {
            let runs = runs.clone();
            let starts = starts.clone();
            move |ctx: JobContext| {
                starts.lock().push(std::time::Instant::now());
                let n = runs.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        panic!("first pass panics");
                    }
                    ctx.cancel.cancelled().await;
                    Ok(())
                }
            }
        });
        wait_until("second run", || runs.load(Ordering::SeqCst) == 2).await;
        let starts = starts.lock().clone();
        assert!(
            starts[1] - starts[0] >= settings.poll * 2,
            "retried before the backoff: {:?}",
            starts[1] - starts[0]
        );
        let report = jobs
            .report()
            .into_iter()
            .find(|j| j.name == "panicky")
            .unwrap();
        assert_eq!(report.state, JobState::Running);
        assert!(
            report
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("panic: first pass panics"),
            "{report:?}"
        );
        assert_eq!(jobs.leases().unwrap().held(), vec!["panicky".to_string()]);
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    #[tokio::test]
    async fn a_leased_body_that_panics_before_returning_its_future_is_retried() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let jobs = Jobs::with_leases(pool.clone(), unhurried("panic-sync"));
        let runs = Arc::new(AtomicUsize::new(0));
        jobs.spawn_leased("panicky-sync", {
            let runs = runs.clone();
            move |ctx: JobContext| {
                if runs.fetch_add(1, Ordering::SeqCst) == 0 {
                    panic!("closure panics");
                }
                async move {
                    ctx.cancel.cancelled().await;
                    Ok(())
                }
            }
        });
        wait_until("second run", || runs.load(Ordering::SeqCst) == 2).await;
        let report = jobs
            .report()
            .into_iter()
            .find(|j| j.name == "panicky-sync")
            .unwrap();
        assert_eq!(report.state, JobState::Running);
        assert!(
            report
                .last_error
                .as_deref()
                .unwrap_or("")
                .contains("panic: closure panics"),
            "{report:?}"
        );
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    #[tokio::test]
    async fn a_lease_session_held_past_the_keepalive_loses_the_lease_and_is_replaced() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = settings("busy");
        let jobs = Jobs::with_leases(pool.clone(), settings.clone());
        let runs = Arc::new(AtomicUsize::new(0));
        let cancelled = Arc::new(AtomicUsize::new(0));
        jobs.spawn_leased("tick", {
            let (runs, cancelled) = (runs.clone(), cancelled.clone());
            move |ctx: JobContext| {
                runs.fetch_add(1, Ordering::SeqCst);
                let cancelled = cancelled.clone();
                async move {
                    ctx.cancel.cancelled().await;
                    cancelled.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        });
        wait_until("first run", || runs.load(Ordering::SeqCst) == 1).await;
        let leases = jobs.leases().unwrap();
        let pid = leases.backend_pid().await.expect("connected");

        // A call stuck on the session (a statement on a silent connection)
        // must not keep the keeper from giving the lease up.
        let busy = leases.conn.lock().await;
        wait_until("the holder is cancelled while the session is busy", || {
            cancelled.load(Ordering::SeqCst) == 1
        })
        .await;
        assert_eq!(leases.held_count(), 0);
        drop(busy);

        wait_until("the lease is taken again", || {
            runs.load(Ordering::SeqCst) == 2
        })
        .await;
        let again = leases.backend_pid().await.unwrap();
        assert_ne!(again, pid, "the busy session is replaced, not reused");
        let aborted = jobs.shutdown(Duration::from_secs(5)).await;
        assert!(aborted.is_empty(), "{aborted:?}");
    }

    #[tokio::test]
    async fn a_busy_session_holding_no_lease_is_kept() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("busy-idle")));
        leases
            .try_acquire("x")
            .await
            .unwrap()
            .unwrap()
            .release()
            .await;
        let pid = leases.backend_pid().await.expect("connected");

        // The keeper times out on the session several times, with no lease to
        // lose. Only its wait for the session runs on the paused clock.
        let busy = leases.conn.lock().await;
        tokio::time::pause();
        for _ in 0..5 {
            let before = tokio::time::Instant::now();
            leases.keepalive_once().await;
            assert!(before.elapsed() >= leases.settings.keepalive);
        }
        tokio::time::resume();
        drop(busy);

        let held = leases.try_acquire("y").await.unwrap().expect("free lease");
        assert_eq!(leases.backend_pid().await, Some(pid), "the session is kept");
        assert!(!held.lost().is_cancelled());
        held.release().await;
    }

    #[tokio::test]
    async fn a_lease_taken_while_the_keeper_gives_a_busy_session_up_leaves_no_lock_behind() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("busy-race");
        let leases = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let held = leases.try_acquire("a").await.unwrap().expect("free lease");

        // A call holds the session past the keepalive. Only the keeper's wait
        // for the session runs on the paused clock: the hook resumes it before
        // any statement, which the server bounds in real time.
        let (free_tx, free_rx) = tokio::sync::oneshot::channel::<()>();
        let (busy_tx, busy_rx) = tokio::sync::oneshot::channel::<()>();
        let holder = tokio::spawn({
            let leases = leases.clone();
            async move {
                let _busy = leases.conn.lock().await;
                busy_tx.send(()).unwrap();
                let _ = free_rx.await;
            }
        });
        busy_rx.await.unwrap();
        // Between the keeper's two steps, the call returns and a job takes "x".
        let (x_tx, x_rx) = tokio::sync::oneshot::channel();
        *leases.between_lose_and_mark.lock() = Some(Box::pin({
            let leases = leases.clone();
            async move {
                tokio::time::resume();
                free_tx.send(()).unwrap();
                holder.await.unwrap();
                let x = leases.try_acquire("x").await.unwrap().expect("free lease");
                let _ = x_tx.send(x);
            }
        }));
        tokio::time::pause();
        leases.keepalive_once().await;
        assert!(held.lost().is_cancelled());
        let x = x_rx.await.unwrap();

        // The next call on the session drops it with "x" on it.
        leases.backend_pid().await;
        assert!(
            x.lost().is_cancelled(),
            "the lease on the dropped session is lost"
        );
        drop(x);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let free: bool = sqlx::query_scalar(
                "SELECT pg_try_advisory_lock(hashtext($1), hashtext($2)) \
                 AND pg_advisory_unlock(hashtext($1), hashtext($2))",
            )
            .bind(&settings.namespace)
            .bind("x")
            .fetch_one(&pool)
            .await
            .unwrap();
            if free {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the lock on \"x\" outlived its lease"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// A TCP relay to Postgres that can go silent: once frozen it keeps both
    /// sockets open and forwards nothing, as a connection dropped without a
    /// reset looks to the client.
    async fn silent_relay(upstream: (String, u16)) -> (u16, Arc<std::sync::atomic::AtomicBool>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let frozen = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let relay_frozen = frozen.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let Ok(server) = tokio::net::TcpStream::connect(upstream.clone()).await else {
                    continue;
                };
                let (client_rd, client_wr) = client.into_split();
                let (server_rd, server_wr) = server.into_split();
                for (mut rd, mut wr) in [
                    (
                        Box::new(client_rd) as Box<dyn tokio::io::AsyncRead + Unpin + Send>,
                        Box::new(server_wr) as Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
                    ),
                    (Box::new(server_rd) as _, Box::new(client_wr) as _),
                ] {
                    let frozen = relay_frozen.clone();
                    tokio::spawn(async move {
                        let mut buf = vec![0u8; 16 * 1024];
                        loop {
                            let n = match rd.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => n,
                            };
                            while frozen.load(Ordering::SeqCst) {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            if wr.write_all(&buf[..n]).await.is_err() {
                                return;
                            }
                        }
                    });
                }
            }
        });
        (port, frozen)
    }

    #[tokio::test]
    async fn a_lease_statement_on_a_silent_connection_times_out_and_loses_every_lease() {
        let Some(pool) = catalyst_db::scratch::pool(2).await else {
            return;
        };
        let options = (*pool.connect_options()).clone();
        let (port, frozen) =
            silent_relay((options.get_host().to_string(), options.get_port())).await;
        let relayed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options.host("127.0.0.1").port(port))
            .await
            .unwrap();
        let settings = unhurried("silent");
        let leases = Arc::new(Leases::new(relayed, settings.clone()));
        let held = leases.try_acquire("a").await.unwrap().expect("free lease");

        // Silent, the relay never answers: the statement ends only at the
        // client's bound, which the paused clock reaches without waiting it out.
        frozen.store(true, Ordering::SeqCst);
        tokio::time::pause();
        let polled = tokio::time::timeout(
            settings.keepalive + Duration::from_secs(1),
            leases.try_acquire("b"),
        )
        .await;
        tokio::time::resume();
        assert!(
            matches!(polled, Ok(Err(_))),
            "the lock statement must fail within the keepalive"
        );
        assert!(held.lost().is_cancelled(), "the held lease is lost");
        assert_eq!(leases.held_count(), 0);
    }

    #[tokio::test]
    async fn spawning_a_finished_name_again_replaces_the_finished_entry() {
        let jobs = Jobs::new();
        jobs.spawn("once", |_ctx| async { Ok(()) });
        wait_until("finished", || {
            state_of(&jobs, "once") == Some(JobState::Finished)
        })
        .await;
        jobs.spawn("once", |ctx| async move {
            ctx.cancel.cancelled().await;
            Ok(())
        });
        let names: Vec<String> = jobs.report().into_iter().map(|j| j.name).collect();
        assert_eq!(names, vec!["once".to_string()]);
        assert_eq!(state_of(&jobs, "once"), Some(JobState::Running));
        jobs.shutdown(Duration::from_secs(2)).await;
    }

    #[test]
    fn lease_timings_from_configuration_are_checked() {
        let settings = LeaseSettings::from_millis("fleet", 5000, 15000).unwrap();
        assert_eq!(settings.keepalive, Duration::from_secs(5));
        assert_eq!(settings.poll, Duration::from_secs(15));
        assert_eq!(settings.statement_timeout(), Duration::from_secs(4));
        assert_eq!(settings.tcp_keepalives(), (5, 2, 3));
        assert_eq!(
            settings.idle_in_transaction_timeout(),
            Duration::from_secs(15)
        );
        assert!(LeaseSettings::default().check().is_ok());
        assert_eq!(
            LeaseSettings::from_millis("fleet", 3000, 3000)
                .unwrap()
                .tcp_keepalives(),
            (3, 1, 3)
        );
        for (namespace, keepalive, poll, want) in [
            ("fleet", 2999, 15000, "at least 3000 ms"),
            ("fleet", 0, 15000, "at least 3000 ms"),
            ("fleet", 5000, 4999, "shorter than its keepalive"),
            ("", 5000, 15000, "namespace is empty"),
        ] {
            let refused = LeaseSettings::from_millis(namespace, keepalive, poll).unwrap_err();
            assert!(refused.contains(want), "{refused}");
        }
    }

    /// The lock of a held lease that is gone from the session (another client
    /// of a shared backend released it, or the backend is not the one that
    /// took it) costs every lease at the next keeper pass.
    #[tokio::test]
    async fn a_keeper_pass_that_misses_a_lock_loses_every_lease() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("missing");
        let leases = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let a = leases.try_acquire("a").await.unwrap().expect("free lease");
        let b = leases.try_acquire("b").await.unwrap().expect("free lease");
        leases.keepalive_once().await;
        assert_eq!(leases.held(), vec!["a".to_string(), "b".to_string()]);
        let pid = leases.backend_pid().await.expect("connected");

        let unlocked: bool =
            sqlx::query_scalar("SELECT pg_advisory_unlock(hashtext($1), hashtext('a'))")
                .bind(&settings.namespace)
                .fetch_one(leases.conn.lock().await.as_mut().expect("connected"))
                .await
                .unwrap();
        assert!(unlocked);
        leases.keepalive_once().await;
        assert_eq!(leases.held_count(), 0);
        assert!(a.lost().is_cancelled() && b.lost().is_cancelled());
        assert_eq!(
            leases.last_loss().as_deref(),
            Some("the lease session no longer holds every lock it took")
        );

        // The session was dropped with the lock of `b` on it: both are free.
        let other = Arc::new(Leases::new(pool.clone(), settings));
        let mut taken = None;
        for _ in 0..500 {
            taken = other.try_acquire("b").await.unwrap();
            if taken.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        taken.expect("the lost lease is free").release().await;
        let again = leases.try_acquire("a").await.unwrap().expect("free lease");
        assert_ne!(leases.backend_pid().await, Some(pid), "a new session");
        again.release().await;
    }

    /// A pooler in transaction mode answers the keeper from a backend that
    /// took none of the locks.
    #[tokio::test]
    async fn a_keeper_pass_on_another_backend_loses_every_lease() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let leases = Arc::new(Leases::new(pool.clone(), unhurried("moved")));
        let held = leases.try_acquire("a").await.unwrap().expect("free lease");
        for holding in leases.held.lock().values_mut() {
            holding.backend_pid += 1;
        }
        leases.keepalive_once().await;
        assert_eq!(leases.held_count(), 0);
        assert!(held.lost().is_cancelled());
        assert_eq!(leases.last_loss().as_deref(), Some(SESSION_MOVED));
        assert!(SESSION_MOVED.contains("session mode"));
    }

    /// Two names with one `hashtext` key, checked against the database.
    async fn colliding_names(pool: &PgPool) -> (String, String) {
        let (first, second) = ("job-1000586", "job-1343171");
        let same: bool = sqlx::query_scalar("SELECT hashtext($1) = hashtext($2)")
            .bind(first)
            .bind(second)
            .fetch_one(pool)
            .await
            .unwrap();
        assert!(same, "{first} and {second} no longer share a key");
        (first.to_string(), second.to_string())
    }

    #[tokio::test]
    async fn a_name_with_the_lock_key_of_another_is_refused_and_leaves_that_lease_whole() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let (first, second) = colliding_names(&pool).await;
        let settings = unhurried("collision");
        let leases = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let held = leases.try_acquire(&first).await.unwrap().expect("free");
        for _ in 0..2 {
            let refused = leases.try_acquire(&second).await.err().expect("refused");
            let sqlx::Error::Configuration(source) = &refused else {
                panic!("{refused:?}");
            };
            let collision = source
                .downcast_ref::<LeaseNameCollision>()
                .expect("a collision");
            assert_eq!(
                (collision.name.as_str(), collision.other.as_str()),
                (second.as_str(), first.as_str())
            );
        }
        assert_eq!(leases.held(), vec![first.clone()]);
        leases.keepalive_once().await;
        assert_eq!(leases.held(), vec![first.clone()], "its lock is still held");

        // The refused calls left no second hold on the reentrant lock: one
        // release frees it for another process.
        held.release().await;
        let other = Arc::new(Leases::new(pool.clone(), settings.clone()));
        other
            .try_acquire(&first)
            .await
            .unwrap()
            .expect("released once, free")
            .release()
            .await;

        // A process that never asked for the first name is refused the
        // second by the fence table, where the first is claimed.
        let third = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let refused = third.try_acquire(&second).await.err().expect("refused");
        let sqlx::Error::Configuration(source) = &refused else {
            panic!("{refused:?}");
        };
        let collision = source
            .downcast_ref::<LeaseNameCollision>()
            .expect("a collision");
        assert_eq!(
            (collision.name.as_str(), collision.other.as_str()),
            (second.as_str(), first.as_str())
        );
        assert_eq!(third.held_count(), 0);
        // The refused claim gave its lock back.
        let fourth = Arc::new(Leases::new(pool.clone(), settings));
        fourth
            .try_acquire(&first)
            .await
            .unwrap()
            .expect("the key is free")
            .release()
            .await;
    }

    #[tokio::test]
    async fn two_leased_jobs_with_one_lock_key_fail_the_startup_check() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let (first, second) = colliding_names(&pool).await;
        let idle = |ctx: JobContext| async move {
            ctx.cancel.cancelled().await;
            Ok(())
        };

        let jobs = Jobs::with_leases(pool.clone(), settings("startup"));
        jobs.spawn_leased("one", idle);
        jobs.spawn_leased("two", idle);
        jobs.spawn_periodic_leased(
            "three",
            PeriodicCfg::every(Duration::from_secs(60)),
            |_| async { Ok(()) },
        );
        jobs.verify_lease_names().await.expect("distinct keys");
        jobs.spawn_leased(first.clone(), idle);
        jobs.spawn_periodic_leased(
            second.clone(),
            PeriodicCfg::every(Duration::from_secs(60)),
            |_| async { Ok(()) },
        );
        let refused = jobs.verify_lease_names().await.unwrap_err().to_string();
        assert!(
            refused.contains(&format!("{first:?}")) && refused.contains(&format!("{second:?}")),
            "{refused}"
        );
        jobs.shutdown(Duration::from_secs(5)).await;

        // Without leases, or standing fleet jobs down, no lock is taken.
        let unleased = Jobs::new();
        unleased.spawn_leased(first.clone(), idle);
        unleased.spawn_leased(second.clone(), idle);
        unleased.verify_lease_names().await.expect("no leases");
        unleased.shutdown(Duration::from_secs(5)).await;
        let replica = Jobs::with_leases(pool.clone(), settings("replica")).with_fleet_jobs(false);
        replica.spawn_leased(first, idle);
        replica.spawn_leased(second, idle);
        replica.verify_lease_names().await.expect("stood down");
        replica.shutdown(Duration::from_secs(5)).await;
    }

    /// The server ends a statement that outlasts its bound with an error
    /// before the client gives the session up, so the other leases survive a
    /// slow control operation.
    #[tokio::test]
    async fn a_slow_statement_in_a_control_operation_keeps_the_leases() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = LeaseSettings {
            keepalive: Duration::from_secs(2),
            ..settings("slow")
        };
        let leases = Arc::new(Leases::new(pool.clone(), settings));
        let guard = leases.try_acquire("name").await.unwrap().expect("free");
        let other = leases.try_acquire("other").await.unwrap().expect("free");
        let pid = leases.backend_pid().await;
        let slow = guard
            .with_connection(|conn| {
                Box::pin(async move {
                    sqlx::query("SELECT pg_sleep(30)")
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await;
        let Err(sqlx::Error::Database(refused)) = &slow else {
            panic!("{slow:?}");
        };
        // The server's cancellation, not the client's bound (an I/O error).
        assert_eq!(refused.code().as_deref(), Some("57014"), "{refused:?}");
        assert!(!guard.lost().is_cancelled() && !other.lost().is_cancelled());
        leases.keepalive_once().await;
        assert_eq!(leases.held(), vec!["name".to_string(), "other".to_string()]);
        assert_eq!(leases.backend_pid().await, pid, "the same session");
        guard.release().await;
        other.release().await;
    }

    /// Ends the lease session of `leases` on the server without telling it:
    /// the process still believes it holds its leases, as one whose
    /// connection dropped does until its next keeper pass.
    async fn end_session_silently(pool: &PgPool, leases: &Leases) {
        let pid = leases.backend_pid().await.expect("connected");
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Polls until another process's lock on `name` is gone and `leases` takes it.
    async fn acquire_soon(leases: &Arc<Leases>, name: &str) -> LeaseGuard {
        for _ in 0..500 {
            if let Some(guard) = leases.try_acquire(name).await.unwrap() {
                return guard;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the lease {name} stayed held");
    }

    /// The first acceptance criterion of the fence: once another process
    /// claimed the lease, no transaction of the stale pass that makes the
    /// check commits.
    #[tokio::test]
    async fn a_stale_pass_is_refused_once_its_successor_claimed_the_lease() {
        let Some(pool) = catalyst_db::scratch::pool(8).await else {
            return;
        };
        let settings = unhurried("fenced");
        let old = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let stale = old.try_acquire("job").await.unwrap().expect("free");
        let mut tx = pool.begin().await.unwrap();
        stale.fence().check(&mut tx).await.expect("current");
        tx.commit().await.unwrap();

        end_session_silently(&pool, &old).await;
        assert!(
            !stale.lost().is_cancelled(),
            "the stale holder has not noticed"
        );
        let new = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let current = acquire_soon(&new, "job").await;
        assert_eq!(current.fence().generation(), stale.fence().generation() + 1);

        let mut tx = pool.begin().await.unwrap();
        let refused = stale.fence().check(&mut tx).await.unwrap_err();
        assert!(refused.is_fenced(), "{refused}");
        let FenceError::Fenced {
            held, current: at, ..
        } = &refused
        else {
            unreachable!()
        };
        assert_eq!((*held, *at), (stale.fence().generation(), Some(held + 1)));
        tx.rollback().await.unwrap();
        // The control of the stale acquisition carries the same fence.
        let mut tx = pool.begin().await.unwrap();
        assert!(stale.control().fence().check(&mut tx).await.is_err());
        tx.rollback().await.unwrap();

        let mut tx = pool.begin().await.unwrap();
        current.fence().check(&mut tx).await.expect("current");
        tx.commit().await.unwrap();
        assert_eq!(
            new.observations()[0].generation,
            current.fence().generation()
        );
        let released = current.fence().clone();
        current.release().await;

        // A release keeps the generation: the next acquisition raises it.
        let again = new.try_acquire("job").await.unwrap().expect("free");
        assert_eq!(again.fence().generation(), released.generation() + 1);
        let mut tx = pool.begin().await.unwrap();
        assert!(released.check(&mut tx).await.unwrap_err().is_fenced());
        tx.rollback().await.unwrap();
        again.release().await;
    }

    /// A transaction of the stale pass that already passed its check commits
    /// before the successor's claim does: the claim waits for it.
    #[tokio::test]
    async fn a_claim_waits_for_a_transaction_that_passed_its_check() {
        let Some(pool) = catalyst_db::scratch::pool(8).await else {
            return;
        };
        let settings = LeaseSettings {
            keepalive: Duration::from_secs(5),
            ..settings("waits")
        };
        let old = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let stale = old.try_acquire("job").await.unwrap().expect("free");
        end_session_silently(&pool, &old).await;

        let mut tx = pool.begin().await.unwrap();
        stale.fence().check(&mut tx).await.expect("not yet claimed");
        let new = Arc::new(Leases::new(pool.clone(), settings));
        let claiming = tokio::spawn({
            let new = new.clone();
            async move { acquire_soon(&new, "job").await }
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !claiming.is_finished(),
            "the claim waits for the checked transaction"
        );
        assert_eq!(new.held_count(), 0, "no lease before its claim");
        tx.commit().await.unwrap();
        let current = claiming.await.unwrap();
        assert_eq!(current.fence().generation(), stale.fence().generation() + 1);
        current.release().await;
    }

    /// A claim that cannot be made within the session's lock timeout takes no
    /// lease and gives the lock back.
    #[tokio::test]
    async fn a_lease_whose_claim_times_out_is_not_taken() {
        let Some(pool) = catalyst_db::scratch::pool(8).await else {
            return;
        };
        let settings = LeaseSettings {
            keepalive: Duration::from_secs(1),
            ..settings("timeout")
        };
        let old = Arc::new(Leases::new(pool.clone(), settings.clone()));
        let stale = old.try_acquire("job").await.unwrap().expect("free");
        let other = old.try_acquire("other").await.unwrap().expect("free");
        let stale = {
            let fence = stale.fence().clone();
            stale.release().await;
            fence
        };

        let mut tx = pool.begin().await.unwrap();
        stale.check(&mut tx).await.expect("not yet claimed");
        let refused = old
            .try_acquire("job")
            .await
            .err()
            .expect("the claim times out");
        let sqlx::Error::Database(database) = &refused else {
            panic!("{refused:?}");
        };
        // The statement and lock timeouts are equal: either ends the wait.
        assert!(
            matches!(database.code().as_deref(), Some("55P03" | "57014")),
            "{database:?}"
        );
        assert_eq!(
            old.held(),
            vec!["other".to_string()],
            "the session and its other lease stay"
        );
        assert!(!other.lost().is_cancelled());
        tx.rollback().await.unwrap();

        let new = Arc::new(Leases::new(pool.clone(), settings));
        let taken = new
            .try_acquire("job")
            .await
            .unwrap()
            .expect("the lock was given back");
        assert_eq!(taken.fence().generation(), stale.generation() + 1);
        taken.release().await;
        other.release().await;
    }

    #[tokio::test]
    async fn a_leased_body_checks_its_fence_and_an_unleased_one_has_none() {
        let Some(pool) = catalyst_db::scratch::pool(8).await else {
            return;
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let body = |pool: PgPool, tx: tokio::sync::mpsc::UnboundedSender<(Option<i64>, bool)>| {
            move |ctx: JobContext| {
                let (pool, tx) = (pool.clone(), tx.clone());
                async move {
                    let mut conn = pool.acquire().await?;
                    let checked = ctx.check_fence(&mut conn).await.is_ok();
                    let _ = tx.send((ctx.fence().map(Fence::generation), checked));
                    ctx.cancel.cancelled().await;
                    Ok(())
                }
            }
        };
        let leased = Jobs::with_leases(pool.clone(), unhurried("body"));
        leased.spawn_leased("job", body(pool.clone(), tx.clone()));
        assert_eq!(rx.recv().await, Some((Some(1), true)));
        leased.shutdown(Duration::from_secs(5)).await;

        let unleased = Jobs::new();
        unleased.spawn_leased("job", body(pool.clone(), tx));
        assert_eq!(rx.recv().await, Some((None, true)));
        unleased.shutdown(Duration::from_secs(5)).await;
    }

    /// Two instances over one database, each with its own registry and lease
    /// session. The first loses its lease session in the middle of a pass
    /// (after its read, before its write) and has not noticed; the second
    /// takes the lease and commits. The first pass's write is then refused,
    /// so what stands is the second instance's.
    #[tokio::test]
    async fn a_pass_whose_lease_session_died_mid_pass_writes_nothing_after_the_takeover() {
        let Some(pool) = catalyst_db::scratch::pool(8).await else {
            return;
        };
        // Beyond the test, so the first instance's keeper never notices.
        let settings = LeaseSettings {
            keepalive: Duration::from_secs(300),
            ..settings("takeover")
        };
        let table = format!("ops.lease_takeover_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TABLE {table} (writer text NOT NULL, writes integer NOT NULL)"
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO {table} VALUES ('nobody', 0)"
        )))
        .execute(&pool)
        .await
        .unwrap();

        #[derive(Debug, PartialEq)]
        enum Step {
            Read,
            Committed,
            Refused,
        }
        // One pass: read, wait for `gate`, then write and check the fence.
        let pass = |writer: &'static str,
                    gate: Arc<tokio::sync::Notify>,
                    steps: tokio::sync::mpsc::UnboundedSender<Step>| {
            let (pool, table) = (pool.clone(), table.clone());
            move |ctx: JobContext| {
                let (pool, table, gate, steps) =
                    (pool.clone(), table.clone(), gate.clone(), steps.clone());
                async move {
                    let _read: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                        "SELECT writes FROM {table}"
                    )))
                    .fetch_one(&pool)
                    .await?;
                    let _ = steps.send(Step::Read);
                    gate.notified().await;
                    let mut tx = pool.begin().await?;
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        "UPDATE {table} SET writer = $1, writes = writes + 1"
                    )))
                    .bind(writer)
                    .execute(&mut *tx)
                    .await?;
                    match ctx.check_fence(&mut tx).await {
                        Ok(()) => {
                            tx.commit().await?;
                            let _ = steps.send(Step::Committed);
                        }
                        Err(refused) => {
                            assert!(refused.is_fenced(), "{refused}");
                            let _ = steps.send(Step::Refused);
                        }
                    }
                    ctx.cancel.cancelled().await;
                    Ok(())
                }
            }
        };

        let first = Jobs::with_leases(pool.clone(), settings.clone());
        let (first_gate, (first_tx, mut first_steps)) = (
            Arc::new(tokio::sync::Notify::new()),
            tokio::sync::mpsc::unbounded_channel(),
        );
        first.spawn_leased("pass", pass("first", first_gate.clone(), first_tx));
        assert_eq!(first_steps.recv().await, Some(Step::Read));

        end_session_silently(&pool, first.leases().unwrap()).await;

        let second = Jobs::with_leases(pool.clone(), settings.clone());
        let (second_gate, (second_tx, mut second_steps)) = (
            Arc::new(tokio::sync::Notify::new()),
            tokio::sync::mpsc::unbounded_channel(),
        );
        second_gate.notify_one();
        second.spawn_leased("pass", pass("second", second_gate, second_tx));
        assert_eq!(second_steps.recv().await, Some(Step::Read));
        assert_eq!(second_steps.recv().await, Some(Step::Committed));

        first_gate.notify_one();
        assert_eq!(first_steps.recv().await, Some(Step::Refused));
        let stands: (String, i32) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT writer, writes FROM {table}"
        )))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stands, ("second".to_string(), 1));
        let generation: i64 = sqlx::query_scalar(
            "SELECT generation FROM ops.job_lease_fence WHERE namespace = $1 AND name = 'pass'",
        )
        .bind(&settings.namespace)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(generation, 2, "one claim per instance");

        first.shutdown(Duration::from_secs(5)).await;
        second.shutdown(Duration::from_secs(5)).await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE {table}")))
            .execute(&pool)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn unfenced_leases_claim_nothing_and_their_fence_accepts_nothing() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = unhurried("unfenced");
        let leases = Arc::new(Leases::unfenced(pool.clone(), settings.clone()));
        let held = leases.try_acquire("job").await.unwrap().expect("free");
        assert_eq!(held.fence().generation(), 0);
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM ops.job_lease_fence WHERE namespace = $1")
                .bind(&settings.namespace)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rows, 0);
        let mut tx = pool.begin().await.unwrap();
        assert!(held.fence().check(&mut tx).await.unwrap_err().is_fenced());
        tx.rollback().await.unwrap();
        held.release().await;
    }

    /// A statement that fails inside a control operation's transaction leaves
    /// it aborted. The rollback is sent with the failure, so the session is
    /// not idle in a transaction when the server's bound on that passes.
    #[tokio::test]
    async fn a_failed_transaction_in_a_control_operation_does_not_cost_the_session() {
        let Some(pool) = catalyst_db::scratch::pool(6).await else {
            return;
        };
        let settings = settings("aborted");
        let idle = settings.idle_in_transaction_timeout();
        let leases = Arc::new(Leases::new(pool.clone(), settings));
        let guard = leases.try_acquire("name").await.unwrap().expect("free");
        let other = leases.try_acquire("other").await.unwrap().expect("free");
        let pid = leases.backend_pid().await.expect("connected");
        let failed = guard
            .with_connection(|conn| {
                Box::pin(async move {
                    use sqlx::Connection;
                    let mut tx = conn.begin().await?;
                    sqlx::query("SELECT 1/0").execute(&mut *tx).await?;
                    tx.commit().await
                })
            })
            .await;
        assert!(
            matches!(failed, Err(sqlx::Error::Database(_))),
            "{failed:?}"
        );
        let state: String = sqlx::query_scalar("SELECT state FROM pg_stat_activity WHERE pid = $1")
            .bind(pid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(state, "idle", "no transaction is left open");

        tokio::time::sleep(idle + Duration::from_millis(300)).await;
        leases.keepalive_once().await;
        assert_eq!(leases.held(), vec!["name".to_string(), "other".to_string()]);
        assert_eq!(leases.backend_pid().await, Some(pid), "the same session");
        assert!(!guard.lost().is_cancelled() && !other.lost().is_cancelled());
        guard.release().await;
        other.release().await;
    }
}
