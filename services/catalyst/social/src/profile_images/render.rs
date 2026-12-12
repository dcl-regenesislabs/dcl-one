//! The external renderer, one process per run writing the body and face PNGs
//! of every avatar in its payload into a work directory: the engine's
//! headless `avatar_render` (bevy, windowless, the default) or the
//! godot-explorer client's `--avatar-renderer` mode on a throwaway X display.
//! Both take the same `avatars.json` payload. Only `catalyst profile-images`
//! starts one ([`super::worker`]).
//!
//! Exit contract of `avatar_render`: 0 with every picture written; 3
//! ([`INCOMPLETE_AVATAR_EXIT`]) with none written means an avatar of the run
//! could not be drawn complete (a body, wearable model, wearable fetch or
//! texture failed to load); 1 means avatars that never finished loading, a
//! failed save or a missing standing clip; 2 bad arguments; 4
//! ([`DOWNLOAD_FAILED_EXIT`]) means every failure of the run was a file that
//! could not be downloaded and a later run may pass. After 4 the worker gives
//! the run's jobs back uncounted, each to run alone after a growing wait, and
//! counts such a run only once a job has had eight of them in a row; a
//! renderer that does not have the code yet never sends it. After 3 or 1 the
//! worker runs each avatar of the run alone, and one that stays broken is
//! retried with a growing wait and ends its job `failed`, so it is not
//! rendered again on every request. Any other end (2, a panic, a signal) is a
//! crash and is handled the same: a host too short of memory for even one
//! avatar therefore fails its jobs. A renderer that could not start is the
//! node's own trouble and counts against no avatar; the worker then claims
//! nothing for a while. Pictures written by a non-zero exit are still kept. The godot
//! backend has no code for an incomplete avatar.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::future::BoxFuture;
use serde_json::{Value, json};
use tokio::process::Command;

pub const BODY_W: u32 = 256;
pub const BODY_H: u32 = 512;

pub const FACE_W: u32 = 256;
pub const FACE_H: u32 = 256;

/// `avatar_render`'s exit code for an avatar that could not be drawn complete.
pub const INCOMPLETE_AVATAR_EXIT: i32 = 3;

/// `avatar_render`'s exit code for a run in which every failure is a file that
/// could not be downloaded for a reason that may pass on a retry.
pub const DOWNLOAD_FAILED_EXIT: i32 = 4;

/// Whether a renderer's exit says an avatar cannot be drawn complete: only the
/// engine's `avatar_render` has that code.
fn is_incomplete_avatar(backend: RenderBackend, code: Option<i32>) -> bool {
    backend == RenderBackend::Bevy && code == Some(INCOMPLETE_AVATAR_EXIT)
}

/// Whether a run that wrote nothing ended as a renderer does that could not
/// draw its avatars (the incomplete-avatar exit, or 1 for avatars that never
/// finished loading), as opposed to crashing.
fn declined(backend: RenderBackend, code: Option<i32>) -> bool {
    matches!(code, Some(0 | 1)) || is_incomplete_avatar(backend, code)
}

/// What a finished run's exit says went wrong on the renderer's side, if
/// anything: `complete` when every entry has its pictures, `nothing` when
/// none has.
fn fault_of(
    backend: RenderBackend,
    code: Option<i32>,
    complete: bool,
    nothing: bool,
) -> Option<Fault> {
    if !complete && backend == RenderBackend::Bevy && code == Some(DOWNLOAD_FAILED_EXIT) {
        Some(Fault::DownloadFailed)
    } else if nothing && !declined(backend, code) {
        Some(Fault::Crashed)
    } else {
        None
    }
}

/// What each avatar after the first adds to a run's time limit.
const ENTRY_TIMEOUT: Duration = Duration::from_secs(15);
/// A run's work directory older than this was left by a run that never
/// cleaned up (its worker was killed); far past any run's time limit at the
/// default settings. [`stale_workdir_age`] raises it for longer limits.
const STALE_WORKDIR_AGE: Duration = Duration::from_secs(60 * 60);

/// The age past which a work directory is no live run's: [`STALE_WORKDIR_AGE`],
/// or twice the time limit of the longest run where the settings make that
/// longer, so a run that is still loading in another worker with the same
/// settings is not swept. Workers that share a work directory root are
/// expected to share the run limit too.
fn stale_workdir_age(longest_run: Duration) -> Duration {
    STALE_WORKDIR_AGE.max(longest_run.saturating_mul(2))
}
/// What every run's work directory is named with. The rest is unique per
/// run: a worker has the same process id in every pod, so a process id alone
/// would let two workers on one volume share, and delete, one directory.
const WORKDIR_PREFIX: &str = "run-";

/// Which renderer `PROFILE_IMAGES_RENDERER` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderBackend {
    /// The engine's `avatar_render` (`PROFILE_IMAGES_AVATAR_RENDER_BIN`).
    Bevy,
    /// The godot-explorer client (`PROFILE_IMAGES_GODOT_*`).
    Godot,
}

impl RenderBackend {
    fn label(self) -> &'static str {
        match self {
            Self::Bevy => "avatar_render",
            Self::Godot => "godot",
        }
    }
}

/// `PROFILE_IMAGES_RENDERER`, its binary, `PROFILE_IMAGES_GODOT_*` and
/// `PROFILE_IMAGES_RENDER_*`.
#[derive(Debug, Clone)]
pub struct RenderSettings {
    pub backend: RenderBackend,
    pub bin: String,
    /// The directory the binary runs in: the godot project root
    /// (`PROFILE_IMAGES_GODOT_PROJECT`, default: two levels above the binary);
    /// `None` runs it in the run's work directory.
    pub work_root: Option<String>,
    pub rendering_method: String,
    pub rendering_driver: String,
    pub dclenv: Option<String>,
    pub display: Option<String>,
    pub extra_args: Vec<String>,
    /// The time limit of a run of one avatar.
    pub timeout_seconds: u64,
    /// The most avatars in one run (`PROFILE_IMAGES_RENDER_BATCH`).
    pub batch: usize,
    pub workdir_root: String,
}

/// One avatar of a run.
#[derive(Debug, Clone)]
pub struct Entry {
    pub entity: String,
    /// The avatar object of the profile's metadata.
    pub avatar: Value,
}

#[derive(Debug, Clone)]
pub struct Pictures {
    pub body: Bytes,
    pub face: Bytes,
}

/// What a run left.
#[derive(Debug, Default)]
pub struct Run {
    /// The pictures of every entry the renderer wrote both of.
    pub pictures: HashMap<String, Pictures>,
    /// Why entries have none: the end of the renderer's output, or what
    /// stopped the run.
    pub error: Option<String>,
    /// The renderer did not get to refuse an avatar or run out of time: it
    /// could not start, or it crashed.
    pub fault: Option<Fault>,
}

/// How a renderer run went wrong on the renderer's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// No process ran: the binary is missing or could not be started. No
    /// avatar is to blame.
    NotStarted,
    /// The process ended without pictures and with a status that is neither
    /// "done" nor "an avatar refused": a panic, a signal, a kill for memory,
    /// bad arguments. An avatar of the run may be the cause.
    Crashed,
    /// The renderer could not download a file an avatar needs, and a later
    /// run may pass ([`DOWNLOAD_FAILED_EXIT`]). No avatar is to blame.
    DownloadFailed,
}

/// What draws avatars: the renderer process, or a stand-in under test.
pub trait Draw: Send + Sync + 'static {
    /// Draws every entry; never fails, the run says what is missing.
    fn draw(&self, entries: Vec<Entry>) -> BoxFuture<'_, Run>;

    /// The longest a run of `entries` avatars takes before it is killed.
    fn time_limit(&self, entries: usize) -> Duration;
}

#[derive(Debug, thiserror::Error)]
enum RenderError {
    #[error("avatar renderer binary not found at {0}")]
    BinaryMissing(PathBuf),
    #[error("failed to spawn the avatar renderer: {0}")]
    Spawn(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("payload serialize error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub struct AvatarRenderer {
    cfg: RenderSettings,
    /// The content endpoint the payload names: this node's own.
    content_base: String,
}

impl AvatarRenderer {
    pub fn new(cfg: RenderSettings, content_base: String) -> Self {
        // A worker that was killed left its runs' work directories behind.
        let renderer = Self { cfg, content_base };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let root = PathBuf::from(&renderer.cfg.workdir_root);
            let age = stale_workdir_age(renderer.time_limit(renderer.cfg.batch));
            runtime.spawn_blocking(move || sweep_stale_workdirs(&root, age));
        }
        renderer
    }

    /// Runs the renderer once over `entries` in `workdir`. `Err` is a
    /// renderer that could not run at all.
    async fn run(&self, entries: &[Entry], workdir: &Path) -> Result<Run, RenderError> {
        let bin = PathBuf::from(&self.cfg.bin);
        if !bin.is_file() {
            return Err(RenderError::BinaryMissing(bin));
        }

        tokio::fs::create_dir_all(workdir).await?;
        let paths: Vec<(PathBuf, PathBuf)> = (0..entries.len())
            .map(|n| {
                (
                    workdir.join(format!("{n}.png")),
                    workdir.join(format!("{n}_face.png")),
                )
            })
            .collect();
        let payload_path = workdir.join("avatars.json");
        let payload = json!({
            "baseUrl": self.content_base,
            "payload": entries.iter().zip(&paths).map(|(entry, (body, face))| json!({
                "entity": entry.entity,
                "destPath": body.to_string_lossy(),
                "width": BODY_W,
                "height": BODY_H,
                "faceDestPath": face.to_string_lossy(),
                "faceWidth": FACE_W,
                "faceHeight": FACE_H,
                "avatar": entry.avatar,
            })).collect::<Vec<_>>(),
        });
        tokio::fs::write(&payload_path, serde_json::to_vec(&payload)?).await?;

        let mut args: Vec<String> = Vec::new();
        if self.cfg.backend == RenderBackend::Godot {
            args.push("--rendering-method".into());
            args.push(self.cfg.rendering_method.clone());
            args.push("--rendering-driver".into());
            args.push(self.cfg.rendering_driver.clone());
            args.push("--avatar-renderer".into());
        }
        args.push("--avatars".into());
        args.push(payload_path.to_string_lossy().into_owned());
        if self.cfg.backend == RenderBackend::Godot
            && let Some(env) = &self.cfg.dclenv
        {
            args.push("--dclenv".into());
            args.push(env.clone());
        }
        args.extend(self.cfg.extra_args.iter().cloned());

        let mut cmd = renderer_command(&bin);
        cmd.args(&args)
            .current_dir(self.cfg.work_root.as_deref().map_or(workdir, Path::new))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(display) = &self.cfg.display {
            cmd.env("DISPLAY", display);
        }
        if self.cfg.backend == RenderBackend::Bevy {
            // The engine keeps its settings and the wearables it downloaded
            // under `DCL_PROFILE_DIR`, on every platform, instead of the
            // user's own directories. Every run of this worker shares one
            // tree, so a wearable is downloaded once. The engine writes each
            // cached file under a staging name of its own before renaming it,
            // so runs side by side do not corrupt each other's files. It
            // refuses a relative path.
            let engine = std::path::absolute(Path::new(&self.cfg.workdir_root).join("engine"))?;
            cmd.env("DCL_PROFILE_DIR", engine);
        }
        cmd.env("DCL_PEER_BASE", peer_base_of(&self.content_base));

        tracing::debug!(entries = entries.len(), backend = self.cfg.backend.label(), bin = %bin.display(), args = ?args, "spawning the avatar renderer");

        let child = cmd.spawn().map_err(|e| RenderError::Spawn(e.to_string()))?;
        // Until the process has ended by itself, leaving this function kills
        // everything it started (godot's X server, the engine's sidecar): at
        // the time limit, on an error, and when the worker stops and drops
        // this future, where kill_on_drop reaches the process alone.
        let mut group = Group(child.id());

        let limit = self.time_limit(entries.len());
        let output = match tokio::time::timeout(limit, child.wait_with_output()).await {
            Ok(Ok(output)) => {
                group.0 = None;
                Some(output)
            }
            Ok(Err(e)) => return Err(RenderError::Spawn(e.to_string())),
            Err(_) => None,
        };
        drop(group);

        // What a run wrote before its time limit is kept: only the avatars
        // it did not reach are drawn again.
        let mut pictures = HashMap::new();
        for (entry, (body, face)) in entries.iter().zip(&paths) {
            if let (Some(body), Some(face)) = (picture(body).await, picture(face).await) {
                pictures.insert(entry.entity.clone(), Pictures { body, face });
            }
        }
        let Some(output) = output else {
            return Ok(Run {
                pictures,
                error: Some(format!("avatar render timed out after {limit:?}")),
                fault: None,
            });
        };
        let complete = pictures.len() == entries.len();
        if complete && !output.status.success() {
            tracing::warn!(status = %output.status, backend = self.cfg.backend.label(), "the renderer exited non-zero after writing every picture; keeping them");
        }
        Ok(Run {
            error: (!complete).then(|| {
                format!(
                    "avatar renderer exited with status {}: {}",
                    output.status,
                    tail_of(&output.stderr, &output.stdout)
                )
            }),
            // 0 is every picture written; 3 and 1 are avatars the renderer
            // could not draw; 4 is a download that failed, whatever the run
            // wrote before it; anything else is the renderer failing.
            fault: fault_of(
                self.cfg.backend,
                output.status.code(),
                complete,
                pictures.is_empty(),
            ),
            pictures,
        })
    }
}

/// The process group of a running renderer, killed when this is dropped
/// while it still names one.
struct Group(Option<u32>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pgid) = self.0 {
            kill_process_group(pgid);
        }
    }
}

/// A run's work directory, removed when the run is over, however it ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Draw for AvatarRenderer {
    fn draw(&self, entries: Vec<Entry>) -> BoxFuture<'_, Run> {
        Box::pin(async move {
            let workdir = Path::new(&self.cfg.workdir_root).join(format!(
                "{WORKDIR_PREFIX}{}-{}",
                std::process::id(),
                uuid::Uuid::new_v4().simple()
            ));
            let _scratch = Scratch(workdir.clone());
            let started = Instant::now();
            let run = self.run(&entries, &workdir).await.unwrap_or_else(|e| Run {
                error: Some(e.to_string()),
                fault: Some(Fault::NotStarted),
                ..Run::default()
            });
            tracing::debug!(entries = entries.len(), drawn = run.pictures.len(), elapsed = ?started.elapsed(), "avatar renderer run ended");
            run
        })
    }

    fn time_limit(&self, entries: usize) -> Duration {
        let extra = u32::try_from(entries.saturating_sub(1)).unwrap_or(u32::MAX);
        Duration::from_secs(self.cfg.timeout_seconds) + ENTRY_TIMEOUT.saturating_mul(extra)
    }
}

/// The engine appends its own `/content/` and `/lambdas/`, so it wants the
/// catalyst root rather than the content endpoint the payload carries.
fn peer_base_of(content_base: &str) -> String {
    let trimmed = content_base.trim_end_matches('/');
    trimmed
        .strip_suffix("/content")
        .unwrap_or(trimmed)
        .to_string()
}

/// The command that starts the renderer: killed when its future is dropped,
/// in a process group of its own (see `kill_process_group`), and with no core
/// dumps, since a crashed renderer's core can fill the worker's disk.
fn renderer_command(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.process_group(0);
        disable_core_dumps(&mut cmd);
    }
    cmd
}

/// Sets the child's core size limit, soft and hard, to 0 before it starts
/// the renderer, so neither the renderer nor anything it spawns can raise it.
#[cfg(unix)]
#[allow(unsafe_code, reason = "pre_exec hook that sets the child's core limit")]
fn disable_core_dumps(cmd: &mut Command) {
    // SAFETY: the hook runs in the forked child before exec, where only
    // async-signal-safe calls are allowed. It calls setrlimit, with a limit
    // on its own stack. setrlimit is not on POSIX's async-signal-safe list,
    // but on glibc, musl and Darwin it is a plain syscall wrapper that takes
    // no locks and allocates nothing. The hook allocates nothing either (an
    // OS error carries only its code) and touches no state shared with the
    // parent.
    unsafe {
        cmd.pre_exec(|| {
            let none = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_CORE, &none) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
}

/// SIGKILLs the whole group `spawn()` put the child in. Runs after kill_on_drop
/// has already SIGKILLed the group leader, so this is what actually reaches
/// what it spawned (godot's X server, the engine's scene sidecar). Best-effort: the group is simply gone when a
/// render exits between the timeout firing and this call, and ESRCH is the
/// ordinary result rather than a fault to report.
#[cfg(unix)]
#[allow(unsafe_code, reason = "libc kill on a process group")]
fn kill_process_group(pgid: u32) {
    let Ok(pgid) = i32::try_from(pgid) else {
        tracing::warn!(pgid, "render process group id out of range; not killed");
        return;
    };
    if pgid <= 0 {
        return;
    }
    // SAFETY: kill takes plain integers and touches no memory; pgid > 0, so -pgid names one group.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
}

/// No process groups here: kill_on_drop has already killed the child itself.
#[cfg(not(unix))]
fn kill_process_group(_pgid: u32) {}

/// Removes work directories older than `max_age`, which a killed worker
/// left behind (a random name is never reused, so nothing else would). Age
/// keeps a run still going in another worker safe; the engine's data
/// directory beside them is not a run's and stays. Best effort.
fn sweep_stale_workdirs(root: &Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let stale = entry
            .file_name()
            .to_string_lossy()
            .starts_with(WORKDIR_PREFIX)
            && entry.metadata().is_ok_and(|m| {
                m.is_dir()
                    && m.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age >= max_age)
            });
        if stale && std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!(removed, root = %root.display(), "removed abandoned render work directories");
    }
    removed
}

/// A picture smaller than this is a blank frame, not an avatar.
const BLANK_BYTES_THRESHOLD: u64 = 3000;

const PNG_START: &[u8] = b"\x89PNG\r\n\x1a\n";
/// The `IEND` chunk every PNG file ends with.
const PNG_END: &[u8] = b"\x00\x00\x00\x00IEND\xaeB`\x82";

/// The picture at `path`, when the renderer wrote one that is not blank and
/// is a whole PNG file: a run stopped at its time limit can leave half of one.
async fn picture(path: &Path) -> Option<Bytes> {
    match tokio::fs::metadata(path).await {
        Ok(m) if m.is_file() && m.len() >= BLANK_BYTES_THRESHOLD => {
            let bytes = tokio::fs::read(path).await.ok()?;
            whole_png(&bytes).then(|| Bytes::from(bytes))
        }
        _ => None,
    }
}

fn whole_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_START) && bytes.ends_with(PNG_END)
}

fn tail_of(stderr: &[u8], stdout: &[u8]) -> String {
    let src = if stderr.is_empty() { stdout } else { stderr };
    let start = src.len().saturating_sub(2048);
    String::from_utf8_lossy(&src[start..]).trim().to_string()
}

#[cfg(all(test, unix))]
mod render_command_tests {
    // On a host whose hard core limit is already 0 (common on Linux CI), this
    // test passes even without `disable_core_dumps`.
    #[tokio::test]
    async fn the_renderer_runs_with_no_core_dumps() {
        let output = super::renderer_command(std::path::Path::new("sh"))
            .args(["-c", "ulimit -S -c; ulimit -H -c"])
            .output()
            .await
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n0\n");
    }
}

#[cfg(test)]
mod peer_base_tests {
    use super::{peer_base_of, whole_png};

    // A directory handle to set its time on: Unix only.
    #[cfg(unix)]
    #[test]
    fn a_stale_work_directory_is_swept_and_a_fresh_one_and_the_engine_data_kept() {
        use super::{STALE_WORKDIR_AGE, sweep_stale_workdirs};
        let root =
            std::env::temp_dir().join(format!("render-sweep-{}", uuid::Uuid::new_v4().simple()));
        let (old, fresh, engine) = (
            root.join("run-1-a"),
            root.join("run-1-b"),
            root.join("engine"),
        );
        for dir in [&old, &fresh, &engine] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let aged = std::time::SystemTime::now() - 2 * STALE_WORKDIR_AGE;
        for dir in [&old, &engine] {
            std::fs::File::open(dir)
                .unwrap()
                .set_modified(aged)
                .unwrap();
        }
        assert_eq!(sweep_stale_workdirs(&root, STALE_WORKDIR_AGE), 1);
        assert!(!old.exists() && fresh.exists() && engine.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_an_exit_the_contract_names_is_an_avatar_the_renderer_could_not_draw() {
        use super::RenderBackend::{Bevy, Godot};
        use super::{
            DOWNLOAD_FAILED_EXIT, Fault, INCOMPLETE_AVATAR_EXIT, declined, fault_of,
            is_incomplete_avatar,
        };
        // A download that failed is no crash and no refused avatar, with or
        // without pictures of other entries; a run that wrote everything is fine.
        for nothing in [true, false] {
            assert_eq!(
                fault_of(Bevy, Some(DOWNLOAD_FAILED_EXIT), false, nothing),
                Some(Fault::DownloadFailed)
            );
        }
        assert_eq!(
            fault_of(Bevy, Some(DOWNLOAD_FAILED_EXIT), true, false),
            None
        );
        assert_eq!(
            fault_of(Godot, Some(DOWNLOAD_FAILED_EXIT), false, true),
            Some(Fault::Crashed)
        );
        assert_eq!(
            fault_of(Bevy, Some(INCOMPLETE_AVATAR_EXIT), false, true),
            None
        );
        assert_eq!(fault_of(Bevy, Some(101), false, true), Some(Fault::Crashed));
        assert_eq!(fault_of(Bevy, Some(101), false, false), None);
        assert!(is_incomplete_avatar(Bevy, Some(INCOMPLETE_AVATAR_EXIT)));
        assert!(!is_incomplete_avatar(Godot, Some(INCOMPLETE_AVATAR_EXIT)));
        for code in [Some(0), Some(1), Some(INCOMPLETE_AVATAR_EXIT)] {
            assert!(declined(Bevy, code), "{code:?}");
        }
        // bad arguments, a panic, a kill, a signal (no code): a crash
        for code in [Some(2), Some(101), Some(137), None] {
            assert!(!declined(Bevy, code), "{code:?}");
        }
        assert!(!declined(Godot, Some(INCOMPLETE_AVATAR_EXIT)));
    }

    #[test]
    fn a_work_directory_is_stale_only_past_the_longest_run_twice_over() {
        use super::{STALE_WORKDIR_AGE, stale_workdir_age};
        use std::time::Duration;
        // The defaults: 120 s and 15 s for each of seven more avatars.
        assert_eq!(
            stale_workdir_age(Duration::from_secs(225)),
            STALE_WORKDIR_AGE
        );
        // A node given an hour a run.
        assert_eq!(
            stale_workdir_age(Duration::from_secs(3600)),
            Duration::from_secs(7200)
        );
    }

    #[test]
    fn a_png_cut_short_is_not_a_picture() {
        let whole = [super::PNG_START, &[0_u8; 64][..], super::PNG_END].concat();
        assert!(whole_png(&whole));
        assert!(!whole_png(&whole[..whole.len() - 4]));
        assert!(!whole_png(&whole[1..]));
        assert!(!whole_png(b""));
    }

    #[test]
    fn the_content_endpoint_is_reduced_to_its_catalyst_root() {
        assert_eq!(
            peer_base_of("http://127.0.0.1:5141/content"),
            "http://127.0.0.1:5141"
        );
        assert_eq!(
            peer_base_of("http://127.0.0.1:5141/content/"),
            "http://127.0.0.1:5141"
        );
    }

    #[test]
    fn a_base_that_is_already_a_root_is_left_alone() {
        assert_eq!(
            peer_base_of("https://peer.example.org"),
            "https://peer.example.org"
        );
        assert_eq!(
            peer_base_of("https://peer.example.org/"),
            "https://peer.example.org"
        );
    }

    /// A path merely ending in the word "content" is not the content endpoint;
    /// stripping it would point the engine at a parent that serves nothing.
    #[test]
    fn only_a_trailing_content_segment_is_stripped() {
        assert_eq!(
            peer_base_of("https://host.example/my-content"),
            "https://host.example/my-content"
        );
        assert_eq!(
            peer_base_of("https://host.example/catalyst/content"),
            "https://host.example/catalyst"
        );
    }
}
