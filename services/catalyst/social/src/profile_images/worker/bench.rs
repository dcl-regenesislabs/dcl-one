//! A hand-run benchmark of the worker with a real renderer: how long one
//! profile takes from its deployment row to its stored pictures, and how fast
//! a backlog drains with each number of workers on one database, as so many
//! worker pods would drain it. It needs a
//! renderer, a Vulkan device and the network, so it runs only when asked:
//!
//! ```sh
//! CATALYST_PROFILE_IMAGES_BENCH=1 PROFILE_IMAGES_AVATAR_RENDER_BIN=... \
//!   CATALYST_TEST_DATABASE_URL="$DATABASE_URL" \
//!   cargo test --release --lib profile_images::worker::bench -- --nocapture
//! ```
//!
//! `PROFILE_IMAGES_BENCH_ENTITIES` names the profile entities to draw
//! (comma-separated); without it the newest `PROFILE_IMAGES_BENCH_PROFILES`
//! (12) of the catalyst at `PROFILE_IMAGES_LIVE_CONTENT_URL` are taken and
//! their ids printed, so a run elsewhere can draw the same ones.
//! `PROFILE_IMAGES_BENCH_WORKERS` (`1,2,4`) lists the numbers of workers to
//! compare, each running one renderer at a time,
//! `PROFILE_IMAGES_BENCH_BATCHES` (`8`) lists the most avatars in a run, each
//! compared with every number of workers, and
//! `PROFILE_IMAGES_BENCH_REPORT` names a file the Markdown report is appended
//! to. Every phase has a database and a blob store of its own; all share one
//! engine data directory, empty when the first phase starts.
//!
//! A phase lasts until none of its jobs is open, so a job that waits for a
//! short retry (a download that failed, an avatar the renderer refused) is
//! waited for and its wait is part of the phase's time. A job whose next
//! retry is further off than [`RETRY_ALLOWANCE`] ends the phase still queued,
//! and its row says so. A renderer that could not start ends its phase at
//! once: the worker gives such a run's jobs back uncounted a minute later,
//! for as long as the renderer fails, so they would never close. The first pass over the backlog also sorts the
//! profiles: the phases after it draw only the ones it drew, so every one of
//! them measures the same avatars and none waits out the retries of an avatar
//! the renderer cannot draw. The sampled profiles have distinct avatars, so
//! none ends `reused`, and the jobs that end `done` are all the drawn ones. A
//! profile that was not drawn is reported in its phase's row; when the first
//! pass draws none, the phases after it are not run and the report says so.
//! The benchmark fails only when the renderer drew nothing at all.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde_json::json;

use super::tests::Stub;
use super::*;
use crate::profile_images::render::{AvatarRenderer, RenderSettings, Run};
use crate::profile_images::{RawSettings, Settings};

/// One renderer run: avatars asked, avatars drawn, seconds.
type RunTime = (usize, usize, f64);

/// The longest a phase sits with nothing to draw, waiting for a job's next
/// retry. A refused avatar is retried after a minute and then two before its
/// job ends `failed`. A failed download is retried after a minute, then two,
/// then four, the wait doubling up to 32 minutes over `jobs::DOWNLOAD_RETRIES`
/// runs (`jobs::retry_download`). The waits of a minute and of two are sat
/// out, so a download that fails once is drawn on its retry; a longer wait
/// ends the phase with the job still queued.
const RETRY_ALLOWANCE: Duration = Duration::from_secs(150);

/// What the jobs of a phase are doing at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Open {
    /// The jobs not closed: being drawn, due, or waiting for a retry.
    jobs: i64,
    /// Of those, the ones being drawn or due.
    busy: i64,
    /// Seconds until the first of the others is due.
    next_due: Option<f64>,
}

/// The jobs of a phase at `now`, or at the database's clock if it is later.
async fn open_jobs(pool: &PgPool, now: chrono::NaiveDateTime) -> Open {
    let (jobs, busy, next_due) = sqlx::query_as(
        "WITH clock AS (SELECT GREATEST($1, timezone('UTC', now())) AS at) \
         SELECT o.jobs, o.busy, EXTRACT(EPOCH FROM o.next - clock.at)::float8 \
         FROM clock, ( \
             SELECT count(*) AS jobs, \
                    count(*) FILTER (WHERE j.status = 'rendering' OR j.next_attempt_at <= c.at) AS busy, \
                    min(j.next_attempt_at) \
                        FILTER (WHERE j.status = 'queued' AND j.next_attempt_at > c.at) AS next \
             FROM social.profile_image_jobs j, clock c \
             WHERE j.status IN ('queued', 'rendering')) o",
    )
    .bind(now)
    .fetch_one(pool)
    .await
    .unwrap();
    Open {
        jobs,
        busy,
        next_due,
    }
}

/// Whether a phase is over: none of its jobs is open, or none is being drawn
/// or due and the next is due more than [`RETRY_ALLOWANCE`] after the last
/// moment one was, `idle` ago.
fn over(open: Open, idle: Duration) -> bool {
    if open.jobs == 0 {
        return true;
    }
    if open.busy > 0 {
        return false;
    }
    open.next_due
        .is_none_or(|due| idle.as_secs_f64() + due > RETRY_ALLOWANCE.as_secs_f64())
}

/// The renderer, with every run timed.
struct Timed {
    inner: Arc<dyn Draw>,
    runs: Mutex<Vec<RunTime>>,
    /// A run found the renderer could not start.
    not_started: AtomicBool,
}

impl Draw for Timed {
    fn draw(&self, entries: Vec<Entry>) -> BoxFuture<'_, Run> {
        Box::pin(async move {
            let asked = entries.len();
            let started = Instant::now();
            let run = self.inner.draw(entries).await;
            if run.fault == Some(Fault::NotStarted) {
                self.not_started.store(true, Ordering::Relaxed);
            }
            self.runs
                .lock()
                .push((asked, run.pictures.len(), started.elapsed().as_secs_f64()));
            run
        })
    }

    fn time_limit(&self, entries: usize) -> Duration {
        self.inner.time_limit(entries)
    }
}

struct Phase {
    name: String,
    profiles: usize,
    workers: usize,
    wall: f64,
    /// Jobs by the status they ended the phase with.
    ended: BTreeMap<String, i64>,
    /// The entities whose jobs ended `done`.
    drawn: Vec<String>,
    /// Seconds from the worker's start to each drawn job's pictures, ascending.
    drawn_after: Vec<f64>,
    runs: Vec<RunTime>,
    /// The phase ended because the renderer could not start.
    not_started: bool,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Drains `profiles` through `workers` workers on one database, each running
/// one renderer at a time, and reports how it went. Ends when no job is open,
/// when the only open jobs wait for a retry further off than
/// [`RETRY_ALLOWANCE`] ([`over`]), when the renderer could not start, or, as a
/// last resort, when the renderers'
/// time limits and twice [`RETRY_ALLOWANCE`] have passed: room for the two
/// short retries a refused avatar waits for.
async fn phase(
    name: &str,
    profiles: &[(String, Value)],
    workers: usize,
    batch: usize,
    renderer: Arc<dyn Draw>,
) -> Option<Phase> {
    // Each worker holds a subscription and uses a connection or two.
    let connections = u32::try_from(workers * 3 + 4).unwrap_or(u32::MAX);
    let pool = crate::db::scratch::isolated_pool(connections).await?;
    let dir =
        std::env::temp_dir().join(format!("cpi-bench-store-{}", uuid::Uuid::new_v4().simple()));
    let storage = Arc::new(Storage::from_config(&dir).await.unwrap());
    // A worker serves this database: its deployments queue jobs.
    jobs::worker_seen(&pool).await.unwrap();
    for (n, (entity, metadata)) in profiles.iter().enumerate() {
        sqlx::query(
            "INSERT INTO content.deployments (deployer_address, version, entity_type, entity_id, \
                 entity_metadata, entity_timestamp, entity_pointers, local_timestamp, auth_chain) \
             VALUES ('0xbench', 'v3', 'profile', $1, $2, timezone('UTC', now()), ARRAY[$3], \
                     timezone('UTC', now()), '[]'::json)",
        )
        .bind(entity)
        .bind(json!({ "v": metadata }))
        .bind(format!("0xbench{n:034}"))
        .execute(&pool)
        .await
        .unwrap();
    }

    let timed = Arc::new(Timed {
        inner: renderer,
        runs: Mutex::new(Vec::new()),
        not_started: AtomicBool::new(false),
    });
    let limit = timed.time_limit(1) * u32::try_from(profiles.len()).unwrap_or(u32::MAX)
        + 2 * RETRY_ALLOWANCE;
    let cancel = CancellationToken::new();
    let (began, started) = (jobs::now(), Instant::now());
    let running: Vec<_> = (0..workers.max(1))
        .map(|_| {
            let worker = Arc::new(Worker::new(
                pool.clone(),
                storage.clone(),
                ImageCache::new(pool.clone(), storage.clone(), 0, None),
                timed.clone(),
                WorkerSettings {
                    batch,
                    poll: Duration::from_secs(1),
                    max_attempts: WorkerSettings::MAX_ATTEMPTS,
                    stop_grace: WorkerSettings::STOP_GRACE,
                    fault_pause: WorkerSettings::FAULT_PAUSE,
                },
            ));
            tokio::spawn(worker.run(cancel.clone()))
        })
        .collect();
    let mut last_busy = Instant::now();
    loop {
        let open = open_jobs(&pool, jobs::now()).await;
        if open.busy > 0 {
            last_busy = Instant::now();
        }
        if over(open, last_busy.elapsed())
            || timed.not_started.load(Ordering::Relaxed)
            || started.elapsed() > limit
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let wall = started.elapsed().as_secs_f64();
    cancel.cancel();
    for worker in running {
        worker.await.unwrap();
    }

    let ended: Vec<(String, i64)> =
        sqlx::query_as("SELECT status, count(*) FROM social.profile_image_jobs GROUP BY status")
            .fetch_all(&pool)
            .await
            .unwrap();
    let done: Vec<(String, f64)> = sqlx::query_as(
        "SELECT entity_id, EXTRACT(EPOCH FROM updated_at - $1)::float8 \
         FROM social.profile_image_jobs WHERE status = 'done' ORDER BY 2",
    )
    .bind(began)
    .fetch_all(&pool)
    .await
    .unwrap();
    let (drawn, drawn_after) = done.into_iter().unzip();
    pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
    let runs = std::mem::take(&mut *timed.runs.lock());
    let not_started = timed.not_started.load(Ordering::Relaxed);
    Some(Phase {
        name: name.to_string(),
        profiles: profiles.len(),
        workers,
        wall,
        ended: ended.into_iter().collect(),
        drawn,
        drawn_after,
        runs,
        not_started,
    })
}

#[test]
fn a_phase_sits_out_short_retries_only() {
    let waiting = |next_due| Open {
        jobs: 1,
        busy: 0,
        next_due: Some(next_due),
    };
    let none = Open {
        jobs: 0,
        busy: 0,
        next_due: None,
    };
    assert!(over(none, Duration::ZERO), "no job open");
    let drawn = Open {
        jobs: 1,
        busy: 1,
        next_due: None,
    };
    assert!(!over(drawn, Duration::from_secs(3600)), "a job being drawn");
    // Right after a run that failed: waits of a minute and of two are sat
    // out, four minutes are not.
    assert!(!over(waiting(60.0), Duration::ZERO));
    assert!(!over(waiting(120.0), Duration::ZERO));
    assert!(over(waiting(240.0), Duration::ZERO));
    // The allowance counts from the last moment a job was drawn or due.
    assert!(!over(waiting(20.0), Duration::from_secs(100)));
    assert!(over(waiting(60.0), Duration::from_secs(100)));
}

#[tokio::test]
async fn a_failed_download_holds_its_phase_for_its_first_two_retries() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    // The benchmark's clock leads the database's by far more than any skew,
    // so the waits are exact.
    let mut at = jobs::now() + chrono::Duration::hours(1);
    assert!(over(open_jobs(&pool, at).await, Duration::ZERO), "no job");
    let waiting = super::tests::entity("bench");
    jobs::enqueue(&pool, &waiting, "0xbench", at, jobs::PRIORITY_DEPLOYMENT)
        .await
        .unwrap();
    let busy = Open {
        jobs: 1,
        busy: 1,
        next_due: None,
    };
    assert_eq!(open_jobs(&pool, at).await, busy, "due");
    let lease = Duration::from_secs(120);
    // Three runs in a row end on a file that is not downloaded.
    let mut retries = Vec::new();
    for _ in 0..3 {
        let claimed = jobs::claim(&pool, at, lease, jobs::Take::Shared, 1)
            .await
            .unwrap();
        let claim = match claimed.first() {
            Some(job) => job.claim,
            None => {
                jobs::claim(&pool, at, lease, jobs::Take::Alone, 1)
                    .await
                    .unwrap()[0]
                    .claim
            }
        };
        assert_eq!(open_jobs(&pool, at).await, busy, "being drawn");
        let back = jobs::retry_download(&pool, std::slice::from_ref(&waiting), claim, "520", at)
            .await
            .unwrap();
        assert_eq!(back, vec![waiting.clone()]);
        let open = open_jobs(&pool, at).await;
        assert_eq!((open.jobs, open.busy), (1, 0), "waiting for its retry");
        let wait = open.next_due.unwrap();
        retries.push((wait, over(open, Duration::ZERO)));
        at += chrono::Duration::from_std(Duration::from_secs_f64(wait)).unwrap();
    }
    // The waits of a minute and of two hold the phase open; four minutes end it.
    assert_eq!(retries, vec![(60.0, false), (120.0, false), (240.0, true)]);
}

/// A renderer whose binary cannot be started.
struct Missing;

impl Draw for Missing {
    fn draw(&self, _entries: Vec<Entry>) -> BoxFuture<'_, Run> {
        Box::pin(async {
            Run {
                pictures: HashMap::new(),
                error: Some("the renderer binary is missing".to_string()),
                fault: Some(Fault::NotStarted),
            }
        })
    }

    fn time_limit(&self, _entries: usize) -> Duration {
        Duration::from_secs(900)
    }
}

#[tokio::test]
async fn a_renderer_that_cannot_start_ends_its_phase_at_once() {
    let profiles = vec![(
        super::tests::entity("bench"),
        json!({ "avatars": [ { "avatar": super::tests::avatar() } ] }),
    )];
    let Some(done) = phase("missing", &profiles, 1, 1, Arc::new(Missing)).await else {
        return;
    };
    assert!(done.not_started);
    assert!(done.drawn.is_empty());
    assert_eq!(done.ended.get("queued"), Some(&1), "given back uncounted");
    // Not the minute the worker waits before it gives the job another run,
    // nor the 15 minutes of the renderer's time limit.
    assert!(done.wall < 30.0, "the phase lasted {} s", done.wall);
    assert!(row(&done).contains("the renderer did not start"));
}

/// Runs one phase, prints its row and keeps it. False when no test database
/// is configured, which ends the benchmark.
async fn step(
    phases: &mut Vec<Phase>,
    name: &str,
    profiles: &[(String, Value)],
    workers: usize,
    batch: usize,
    renderer: Arc<dyn Draw>,
) -> bool {
    let Some(done) = phase(name, profiles, workers, batch, renderer).await else {
        eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
        return false;
    };
    println!("{}", row(&done));
    phases.push(done);
    true
}

fn row(phase: &Phase) -> String {
    let drawn = phase.drawn_after.len();
    let mut other: Vec<String> = phase
        .ended
        .iter()
        .filter(|(status, _)| status.as_str() != "done")
        .map(|(status, count)| format!("{count} {status}"))
        .collect();
    if phase.not_started {
        other.push("the renderer did not start".to_string());
    }
    let median = phase
        .drawn_after
        .get(drawn.saturating_sub(1) / 2)
        .copied()
        .unwrap_or(0.0);
    let last = phase.drawn_after.last().copied().unwrap_or(0.0);
    // How many runs asked for how many avatars, the largest runs first: `3x8 1x4`.
    let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
    for run in &phase.runs {
        *sizes.entry(run.0).or_default() += 1;
    }
    let run_seconds: f64 = phase.runs.iter().map(|run| run.2).sum();
    let mean_run = if phase.runs.is_empty() {
        0.0
    } else {
        run_seconds / phase.runs.len() as f64
    };
    format!(
        "| {} | {} | {} | {:.1} | {:.2} | {}{} | {:.1} / {:.1} | {} ({}) | {:.1} |",
        phase.name,
        phase.profiles,
        phase.workers,
        phase.wall,
        drawn as f64 / phase.wall.max(0.001),
        drawn,
        if other.is_empty() {
            String::new()
        } else {
            format!(" ({})", other.join(", "))
        },
        median,
        last,
        phase.runs.len(),
        sizes
            .iter()
            .rev()
            .map(|(avatars, runs)| format!("{runs}x{avatars}"))
            .collect::<Vec<_>>()
            .join(" "),
        mean_run,
    )
}

/// The profile entities to draw and the metadata of each.
async fn profiles(content_url: &str) -> Vec<(String, Value)> {
    let ids: Vec<String> = match variable("PROFILE_IMAGES_BENCH_ENTITIES") {
        Some(listed) => listed
            .split(',')
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
            .collect(),
        None => {
            let wanted: usize = variable("PROFILE_IMAGES_BENCH_PROFILES")
                .and_then(|n| n.parse().ok())
                .unwrap_or(12);
            // More than wanted: a profile without an avatar is left out below.
            let listing: Value = reqwest::get(format!(
                "{content_url}/pointer-changes?entityType=profile&limit={}",
                wanted * 2
            ))
            .await
            .expect("listing the newest profiles")
            .json()
            .await
            .expect("the listing's json");
            let mut ids: Vec<String> = listing["deltas"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|delta| delta["entityId"].as_str().map(str::to_string))
                .collect();
            ids.dedup();
            ids.truncate(wanted * 2);
            ids
        }
    };
    let wanted = variable("PROFILE_IMAGES_BENCH_ENTITIES").map_or_else(
        || {
            variable("PROFILE_IMAGES_BENCH_PROFILES")
                .and_then(|n| n.parse().ok())
                .unwrap_or(12)
        },
        |_| usize::MAX,
    );
    let mut found = Vec::new();
    let mut looks = std::collections::HashSet::new();
    for id in ids {
        if found.len() >= wanted {
            break;
        }
        let manifest: Value = reqwest::get(format!("{content_url}/contents/{id}"))
            .await
            .expect("fetching a profile entity")
            .json()
            .await
            .expect("the profile entity's json");
        let metadata = manifest["metadata"].clone();
        let Some(avatar) = metadata["avatars"][0]["avatar"].as_object() else {
            continue;
        };
        // Two profiles with one look would share a render and skew the count.
        if looks.insert(avatar_hash(&Value::Object(avatar.clone()))) {
            found.push((id, metadata));
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the benchmark prints its report"
)]
async fn a_backlog_of_real_profiles_is_drawn_by_each_number_of_workers() {
    if variable("CATALYST_PROFILE_IMAGES_BENCH").as_deref() != Some("1") {
        eprintln!("skipping: CATALYST_PROFILE_IMAGES_BENCH=1 not set");
        return;
    }
    let content_url = variable("PROFILE_IMAGES_LIVE_CONTENT_URL")
        .unwrap_or_else(|| "https://peer.decentraland.org/content".to_string());
    let work = std::env::temp_dir().join(format!("cpi-bench-{}", uuid::Uuid::new_v4().simple()));
    let raw = RawSettings {
        cache_dir: work.to_string_lossy().into_owned(),
        renderer: variable("PROFILE_IMAGES_RENDERER").unwrap_or_default(),
        avatar_render_bin: variable("PROFILE_IMAGES_AVATAR_RENDER_BIN").unwrap_or_default(),
        godot_bin: variable("PROFILE_IMAGES_GODOT_BIN").unwrap_or_default(),
        godot_project: variable("PROFILE_IMAGES_GODOT_PROJECT").unwrap_or_default(),
        godot_display: variable("PROFILE_IMAGES_GODOT_DISPLAY").unwrap_or_default(),
        dclenv: variable("PROFILE_IMAGES_DCLENV").unwrap_or_default(),
        render_timeout_seconds: variable("PROFILE_IMAGES_RENDER_TIMEOUT_SECONDS")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0),
        content_public_url: content_url.clone(),
        ..Default::default()
    };
    let render = RenderSettings::parse(&raw).unwrap();
    let settings = Settings::parse(raw).unwrap();
    let batches: Vec<usize> = variable("PROFILE_IMAGES_BENCH_BATCHES")
        .unwrap_or_else(|| "8".to_string())
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .filter(|n| *n > 0)
        .collect();
    let batch = batches.first().copied().unwrap_or(8);
    let workers: Vec<usize> = variable("PROFILE_IMAGES_BENCH_WORKERS")
        .unwrap_or_else(|| "1,2,4".to_string())
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .filter(|n| *n > 0)
        .collect();

    let sampled = profiles(&content_url).await;
    assert!(!sampled.is_empty(), "no profile with an avatar to draw");
    println!(
        "PROFILE_IMAGES_BENCH_ENTITIES={}",
        sampled
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    let renderer_name = Path::new(&render.bin)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let renderer: Arc<dyn Draw> = Arc::new(AvatarRenderer::new(
        render,
        settings.content_public_url.clone(),
    ));
    let mut phases = Vec::new();
    let most = workers.iter().copied().max().unwrap_or(1);
    for name in [
        "One profile, empty engine data",
        "One profile, kept engine data",
    ] {
        if !step(&mut phases, name, &sampled[..1], 1, batch, renderer.clone()).await {
            return;
        }
    }
    let first_pass = "Backlog, first pass (wearables downloaded)";
    if !step(
        &mut phases,
        first_pass,
        &sampled,
        most,
        batch,
        renderer.clone(),
    )
    .await
    {
        return;
    }
    // The first pass sorted the profiles: the phases after it draw the ones it
    // drew, so each measures the same avatars with kept engine data.
    let first = phases
        .last()
        .map(|done| done.drawn.clone())
        .unwrap_or_default();
    let drawable: Vec<(String, Value)> = sampled
        .iter()
        .filter(|(id, _)| first.contains(id))
        .cloned()
        .collect();
    // Every batch size with every number of workers: where an avatar costs
    // more in a batch than alone, small runs draw a backlog faster.
    if drawable.is_empty() {
        println!("The first pass drew no profile: the backlog phases are not run.");
    } else {
        for batch in &batches {
            for count in &workers {
                let name = format!("Backlog, at most {batch} to a run");
                if !step(
                    &mut phases,
                    &name,
                    &drawable,
                    *count,
                    *batch,
                    renderer.clone(),
                )
                .await
                {
                    return;
                }
            }
        }
    }
    let drew = phases.iter().any(|done| !done.drawn.is_empty());
    // The worker and the stores alone: a stand-in renderer that answers at once.
    let instant: Vec<(String, Value)> = (0..200)
        .map(|_| {
            (
                super::tests::entity("bench"),
                json!({ "avatars": [ { "avatar": super::tests::avatar() } ] }),
            )
        })
        .collect();
    let alone = "No renderer: the worker and the stores alone";
    if !step(
        &mut phases,
        alone,
        &instant,
        most,
        batch,
        Arc::new(Stub::default()),
    )
    .await
    {
        return;
    }
    let _ = std::fs::remove_dir_all(&work);
    let mut report = String::new();
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    let _ = writeln!(report, "### Profile images worker benchmark\n");
    let _ = writeln!(
        report,
        "Renderer `{renderer_name}`, {} on {} with {cores} cores; {} profiles, {} of them drawn in the first \
         pass and used by the phases after it; at most {batch} avatars to a run unless a phase says otherwise. \
         Each worker runs one renderer at a time and takes a full run's worth of jobs, so workers do not split \
         a small backlog evenly. A phase lasts until none of its jobs is open, so a job's wait for a retry is \
         in its time.\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        sampled.len(),
        drawable.len(),
    );
    let _ = writeln!(
        report,
        "| Phase | Profiles | Workers | Wall s | Avatars/s | Drawn | Pictures after s, median / last | Runs (runs x avatars asked) | Mean run s |"
    );
    let _ = writeln!(
        report,
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- |"
    );
    for done in &phases {
        let _ = writeln!(report, "{}", row(done));
    }
    if drawable.is_empty() {
        let _ = writeln!(
            report,
            "\nThe first pass drew no profile, so the phases that compare batch sizes and numbers of \
             workers were not run."
        );
    }
    println!("\n{report}");
    if let Some(file) = variable("PROFILE_IMAGES_BENCH_REPORT") {
        use std::io::Write as _;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(PathBuf::from(file))
            .unwrap();
        out.write_all(report.as_bytes()).unwrap();
    }
    // A profile that was not drawn is in its row. Only a renderer that drew
    // nothing in any phase means the benchmark measured nothing.
    assert!(drew, "the renderer drew no profile in any phase");
    // The stand-in renderer refuses nothing: a profile it left undrawn is the
    // worker's or the stores' fault.
    let stood_in = phases.last().map_or(0, |done| done.drawn.len());
    assert_eq!(
        stood_in,
        instant.len(),
        "the worker and the stores alone left profiles undrawn"
    );
}
