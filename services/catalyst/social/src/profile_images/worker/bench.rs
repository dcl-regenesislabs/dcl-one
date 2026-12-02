//! A hand-run benchmark of the worker with a real renderer: how long one
//! profile takes from its deployment row to its stored pictures, and how fast
//! a backlog drains at each ceiling of renderer processes. It needs a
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
//! `PROFILE_IMAGES_BENCH_CEILINGS` (`1,3,5`) lists the ceilings to compare,
//! `PROFILE_IMAGES_BENCH_BATCHES` (`8`) lists the most avatars in a run, each
//! compared at every ceiling, and
//! `PROFILE_IMAGES_BENCH_REPORT` names a file the Markdown report is appended
//! to. Every phase has a database and a blob store of its own; all share one
//! engine data directory, empty when the first phase starts.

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

/// One phase to run: its name, its profiles, its ceiling, the most avatars
/// to a run and what draws.
type Step<'a> = (String, &'a [(String, Value)], usize, usize, Arc<dyn Draw>);

/// The renderer, with every run timed.
struct Timed {
    inner: Arc<dyn Draw>,
    runs: Mutex<Vec<RunTime>>,
}

impl Draw for Timed {
    fn draw(&self, entries: Vec<Entry>) -> BoxFuture<'_, Run> {
        Box::pin(async move {
            let asked = entries.len();
            let started = Instant::now();
            let run = self.inner.draw(entries).await;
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
    ceiling: usize,
    wall: f64,
    /// Jobs by the status they ended the phase with.
    ended: BTreeMap<String, i64>,
    /// Seconds from the worker's start to each drawn job's pictures, ascending.
    drawn_after: Vec<f64>,
    runs: Vec<RunTime>,
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

/// Drains `profiles` through a worker with `ceiling` renderer slots and
/// reports how it went. Ends when no job is being drawn or due.
async fn phase(
    name: &str,
    profiles: &[(String, Value)],
    ceiling: usize,
    batch: usize,
    renderer: Arc<dyn Draw>,
) -> Option<Phase> {
    let pool = crate::db::scratch::isolated_pool(8).await?;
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
    });
    let limit = timed.time_limit(1) * u32::try_from(profiles.len()).unwrap_or(u32::MAX);
    let worker = Arc::new(Worker::new(
        pool.clone(),
        storage.clone(),
        ImageCache::new(pool.clone(), storage, 0, None),
        timed.clone(),
        WorkerSettings {
            ceiling,
            batch,
            poll: Duration::from_secs(1),
            max_attempts: WorkerSettings::MAX_ATTEMPTS,
            stop_grace: WorkerSettings::STOP_GRACE,
        },
    ));
    let cancel = CancellationToken::new();
    let (began, started) = (jobs::now(), Instant::now());
    let running = tokio::spawn(worker.run(cancel.clone()));
    loop {
        let busy: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM social.profile_image_jobs WHERE status = 'rendering' \
             OR (status = 'queued' AND next_attempt_at <= GREATEST($1, timezone('UTC', now())))",
        )
        .bind(jobs::now())
        .fetch_one(&pool)
        .await
        .unwrap();
        if busy == 0 || started.elapsed() > limit {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let wall = started.elapsed().as_secs_f64();
    cancel.cancel();
    running.await.unwrap();

    let ended: Vec<(String, i64)> =
        sqlx::query_as("SELECT status, count(*) FROM social.profile_image_jobs GROUP BY status")
            .fetch_all(&pool)
            .await
            .unwrap();
    let drawn_after: Vec<f64> = sqlx::query_scalar(
        "SELECT EXTRACT(EPOCH FROM updated_at - $1)::float8 FROM social.profile_image_jobs \
         WHERE status = 'done' ORDER BY 1",
    )
    .bind(began)
    .fetch_all(&pool)
    .await
    .unwrap();
    pool.close().await;
    let _ = std::fs::remove_dir_all(&dir);
    let runs = std::mem::take(&mut *timed.runs.lock());
    Some(Phase {
        name: name.to_string(),
        profiles: profiles.len(),
        ceiling,
        wall,
        ended: ended.into_iter().collect(),
        drawn_after,
        runs,
    })
}

fn row(phase: &Phase) -> String {
    let drawn = phase.drawn_after.len();
    let other: Vec<String> = phase
        .ended
        .iter()
        .filter(|(status, _)| status.as_str() != "done")
        .map(|(status, count)| format!("{count} {status}"))
        .collect();
    let median = phase
        .drawn_after
        .get(drawn.saturating_sub(1) / 2)
        .copied()
        .unwrap_or(0.0);
    let last = phase.drawn_after.last().copied().unwrap_or(0.0);
    let mut sizes: Vec<usize> = phase.runs.iter().map(|run| run.0).collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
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
        phase.ceiling,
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
            .map(usize::to_string)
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
async fn a_backlog_of_real_profiles_is_drawn_at_each_ceiling() {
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
    let ceilings: Vec<usize> = variable("PROFILE_IMAGES_BENCH_CEILINGS")
        .unwrap_or_else(|| "1,3,5".to_string())
        .split(',')
        .filter_map(|n| n.trim().parse().ok())
        .collect();

    let drawn = profiles(&content_url).await;
    assert!(!drawn.is_empty(), "no profile with an avatar to draw");
    println!(
        "PROFILE_IMAGES_BENCH_ENTITIES={}",
        drawn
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
    let one = &drawn[..1];
    let most = ceilings.iter().copied().max().unwrap_or(1);
    let mut plan: Vec<Step<'_>> = vec![
        (
            "One profile, empty engine data".into(),
            one,
            1,
            batch,
            renderer.clone(),
        ),
        (
            "One profile, kept engine data".into(),
            one,
            1,
            batch,
            renderer.clone(),
        ),
        (
            "Backlog, first pass (wearables downloaded)".into(),
            &drawn,
            most,
            batch,
            renderer.clone(),
        ),
    ];
    // Every batch size at every ceiling, over the same profiles and kept
    // engine data: where an avatar costs more in a batch than alone, small
    // runs draw a backlog faster.
    for batch in &batches {
        for ceiling in &ceilings {
            plan.push((
                format!("Backlog, at most {batch} to a run"),
                &drawn,
                *ceiling,
                *batch,
                renderer.clone(),
            ));
        }
    }
    // The worker and the stores alone: a stand-in renderer that answers at once.
    let instant: Vec<(String, Value)> = (0..200)
        .map(|_| {
            (
                super::tests::entity("bench"),
                json!({ "avatars": [ { "avatar": super::tests::avatar() } ] }),
            )
        })
        .collect();
    plan.push((
        "No renderer: the worker and the stores alone".into(),
        &instant,
        most,
        batch,
        Arc::new(Stub::default()),
    ));
    for (name, profiles, ceiling, batch, renderer) in plan {
        let Some(done) = phase(&name, profiles, ceiling, batch, renderer).await else {
            eprintln!("skipping: CATALYST_TEST_DATABASE_URL not set");
            return;
        };
        println!("{}", row(&done));
        phases.push(done);
    }
    let _ = std::fs::remove_dir_all(&work);

    let mut report = String::new();
    let cores = std::thread::available_parallelism().map_or(0, std::num::NonZero::get);
    let _ = writeln!(report, "### Profile images worker benchmark\n");
    let _ = writeln!(
        report,
        "Renderer `{renderer_name}`, {} on {} with {cores} cores; {} profiles; at most {batch} avatars to a run \
         unless a phase says otherwise. A ceiling of two or more keeps one slot for readers, so \
         `ceiling - 1` runs draw the backlog.\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        drawn.len(),
    );
    let _ = writeln!(
        report,
        "| Phase | Profiles | Ceiling | Wall s | Avatars/s | Drawn | Pictures after s, median / last | Runs (avatars in each) | Mean run s |"
    );
    let _ = writeln!(
        report,
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- |"
    );
    for done in &phases {
        let _ = writeln!(report, "{}", row(done));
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
    assert!(
        phases.iter().all(|done| !done.drawn_after.is_empty()),
        "a phase drew nothing"
    );
}
