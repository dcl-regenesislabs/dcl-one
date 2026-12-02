//! Bake-on-miss: a tile the store misses is queued for the engine's `impost`
//! renderer (`engine/src/bin/impost.rs`, shipped in the engine's
//! `batch-tools` package with its `dcl_deno_ipc` sidecar), run under an
//! optional display wrapper with a hard timeout that kills its whole process
//! group. It loads the scenes from this node's own realm and content, and
//! each run gets private XDG data/cache/config dirs inside its staging
//! directory, so its session log and caches go with it.
//! The renderer writes zips for every level up to the tile's under a
//! staging directory; each one is verified against its key (the crc in the
//! name must be the spec's) and landed in the store, then the store is
//! evicted back under its budget.
//!
//! The queue lives under the store root (`BVIMPOSTERS_STORE_ROOT`): a miss
//! leaves a marker `bake/wanted/<level>,<x>,<y>` (at most `queue_depth` of
//! them, a tile once), and the worker, while its process holds the
//! `imposters-bake` lease, takes them oldest first, one at a time, holding
//! the tile under `bake/inflight/` meanwhile; a marker another holder has
//! locked is left to it. An API replica stands the worker down. The
//! supported setup is a root local to each process: only the lease
//! holder's own misses are baked. A root shared between processes is not
//! supported: with job leases off every process would bake, and nothing
//! here refuses that. The marker's lock and record only keep a second
//! holder of one root from taking or removing a marker in use. A held
//! marker records its holder (a token drawn per queue) and when the bake
//! started, and the holder keeps the file locked while it bakes. The worker reclaims a held marker,
//! counting a failed bake, once no process holds its lock or it is older
//! than the bake timeout plus a grace; a marker without a record goes by its
//! age alone. A tile held when the lease ends goes back to the queue, unless
//! another holder took its marker meanwhile. Failures feed the bake
//! quarantine (`quarantine`). A bake starts only once the realm
//! answers `/about` with 200 (a bootstrapping node answers 503, and the
//! renderer then never loads a scene); until then the tile is dropped
//! without counting against it, and the next miss asks again. The
//! renderer's output goes to `impost.log` in the staging directory, and a
//! failed bake carries its last lines.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::filecache::FileCache;
use crate::imposters::key::{TileKey, parse_zip_request};
use crate::imposters::quarantine::Quarantine;
use crate::imposters::zips;

/// How often the baker looks for markers other processes left ([`BakeConfig::poll`]).
pub const POLL: Duration = Duration::from_secs(5);
/// A tile baked successfully is not baked again for this long, whatever crc
/// a later miss asked for; short, so a redeployed scene's imposter follows soon.
const BAKE_COOLDOWN: Duration = Duration::from_secs(600);
const MAX_RECENT_BAKES: usize = 10_000;
/// How long past the bake timeout a held marker stays its holder's: the realm
/// check, the harvest and the eviction pass run outside the timeout.
const HOLD_GRACE: Duration = Duration::from_secs(300);

#[derive(Clone, Debug)]
pub struct BakeConfig {
    /// `BVIMPOSTERS_BAKE_WRAPPER`: a command prefix giving the renderer its
    /// display (e.g. `xvfb-run -a`); empty runs it directly.
    pub wrapper: String,
    /// `BVIMPOSTERS_IMPOST_BIN`.
    pub bin: String,
    /// `BVIMPOSTERS_IMPOST_SERVER`: the realm the renderer loads.
    pub server: String,
    /// `BVIMPOSTERS_IMPOST_CONTENT_SERVER`; empty omits `--content-server`.
    pub content_server: String,
    /// `BVIMPOSTERS_IMPOST_SDK6_ADAPTION_LAYER`; empty omits
    /// `--sdk6-adaption-layer`, and an SDK6 scene then bakes empty.
    pub sdk6_adaption_layer: String,
    pub timeout: Duration,
    pub queue_depth: usize,
    /// [`POLL`]; no environment variable sets it.
    pub poll: Duration,
}

pub struct BakeQueue {
    cfg: BakeConfig,
    http: reqwest::Client,
    store: Arc<FileCache>,
    quarantine: Arc<Quarantine>,
    wanted: PathBuf,
    inflight: PathBuf,
    notify: Notify,
    recent: parking_lot::Mutex<std::collections::HashMap<TileKey, std::time::Instant>>,
    /// Names this queue as the holder in the markers it takes.
    token: String,
}

fn marker_name(tile: &TileKey) -> String {
    format!("{},{},{}", tile.level, tile.x, tile.y)
}

fn parse_marker(name: &str) -> Option<TileKey> {
    let mut parts = name.split(',');
    let level = parts.next()?.parse().ok()?;
    let x = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    TileKey::new(level, x, y)
}

/// A held marker's record: its holder's token and when the bake started.
fn holder_record(token: &str, started: SystemTime) -> String {
    let secs = started
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{token} {secs}\n")
}

fn parse_record(text: &str) -> Option<(&str, SystemTime)> {
    let (token, secs) = text.trim().split_once(' ')?;
    let secs = secs.parse().ok()?;
    Some((token, SystemTime::UNIX_EPOCH + Duration::from_secs(secs)))
}

/// Whether `path` still names the file `file` has open: a marker removed and
/// created again, or renamed over, since the open is another file.
#[cfg(unix)]
fn same_file(file: &std::fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (file.metadata(), std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_file: &std::fs::File, path: &Path) -> bool {
    path.exists()
}

/// The markers under `dir`, oldest first; a name that is no tile is dropped.
fn markers(dir: &Path) -> Vec<(TileKey, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(SystemTime, TileKey, PathBuf)> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(tile) = entry.file_name().to_str().and_then(parse_marker) else {
            let _ = std::fs::remove_file(&path);
            continue;
        };
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        found.push((modified, tile, path));
    }
    found.sort();
    found
        .into_iter()
        .map(|(_, tile, path)| (tile, path))
        .collect()
}

/// A marker taken for a bake: its path under `inflight/`, the open file
/// that keeps it locked, and when it was queued.
struct Claim {
    held: PathBuf,
    lock: std::fs::File,
    queued: Option<SystemTime>,
}

impl BakeQueue {
    pub fn new(cfg: BakeConfig, store: Arc<FileCache>, quarantine: Arc<Quarantine>) -> Arc<Self> {
        let wanted = store.root().join("bake/wanted");
        let inflight = store.root().join("bake/inflight");
        for dir in [&wanted, &inflight] {
            if let Err(e) = std::fs::create_dir_all(dir) {
                tracing::warn!(dir = %dir.display(), error = %e, "creating the bake queue");
            }
        }
        Arc::new(Self {
            cfg,
            http: realm_client(),
            store,
            quarantine,
            wanted,
            inflight,
            notify: Notify::new(),
            recent: parking_lot::Mutex::new(std::collections::HashMap::new()),
            token: uuid::Uuid::new_v4().simple().to_string(),
        })
    }

    /// Takes `wanted` for a bake: locks it, writes this holder's record and
    /// moves it under `inflight/`. The returned file keeps the lock. A marker
    /// removed and queued again since it was opened is another file, and is
    /// left for the next pass. The record is best effort (a full disk fails
    /// it): a marker without one goes by its age.
    fn claim(&self, tile: &TileKey, wanted: &Path) -> std::io::Result<Claim> {
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(wanted)?;
        file.try_lock()?;
        if !same_file(&file, wanted) {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let queued = file.metadata().and_then(|m| m.modified()).ok();
        let record = holder_record(&self.token, SystemTime::now());
        if let Err(e) = file
            .set_len(0)
            .and_then(|()| file.write_all(record.as_bytes()))
        {
            tracing::warn!(tile = %tile.label(), error = %e, "bake marker record not written");
        }
        let held = self.inflight.join(marker_name(tile));
        std::fs::rename(wanted, &held)?;
        Ok(Claim {
            held,
            lock: file,
            queued,
        })
    }

    /// The oldest wanted marker this queue can take. A marker another holder
    /// has locked, or has already moved, is left to it; one that cannot be
    /// taken for any other reason is dropped.
    fn claim_next(&self) -> Option<(TileKey, PathBuf, Claim)> {
        for (tile, wanted) in markers(&self.wanted) {
            match self.claim(&tile, &wanted) {
                Ok(claim) => return Some((tile, wanted, claim)),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::NotFound
                    ) => {}
                Err(e) => {
                    tracing::warn!(tile = %tile.label(), error = %e, "bake marker unmovable, dropped");
                    let _ = std::fs::remove_file(&wanted);
                }
            }
        }
        None
    }

    /// Whether the marker of `claim` is still this queue's: it names this
    /// holder, or carries no record (its write failed) and is the file the
    /// claim locked.
    fn still_ours(&self, claim: &Claim) -> bool {
        let text = std::fs::read_to_string(&claim.held).unwrap_or_default();
        match parse_record(&text) {
            Some((token, _)) => token == self.token,
            None => same_file(&claim.lock, &claim.held),
        }
    }

    /// Puts a claimed marker back in the queue with the age it was queued
    /// at, so it keeps its oldest-first place; a marker another holder took
    /// is left to it. Answers whether it went back.
    fn requeue(&self, tile: &TileKey, wanted: &Path, claim: &Claim) -> bool {
        if !self.still_ours(claim) {
            tracing::warn!(tile = %tile.label(), "bake marker taken by another holder, not requeued");
            return false;
        }
        if let Some(queued) = claim.queued {
            let _ = claim.lock.set_modified(queued);
        }
        if let Err(e) = std::fs::rename(&claim.held, wanted) {
            tracing::warn!(tile = %tile.label(), error = %e, "bake marker not requeued");
            return false;
        }
        true
    }

    /// Counts a failed bake for each held marker whose holder is gone (no
    /// lock on it) or overdue, and removes it. A marker without a record
    /// goes by its age alone.
    fn reclaim(&self) {
        let now = SystemTime::now();
        for (tile, held) in markers(&self.inflight) {
            let Ok(file) = std::fs::File::open(&held) else {
                continue;
            };
            let text = std::fs::read_to_string(&held).unwrap_or_default();
            let record = parse_record(&text);
            let started = match record {
                Some((_, started)) => started,
                None => file.metadata().and_then(|m| m.modified()).unwrap_or(now),
            };
            let overdue =
                now.duration_since(started).unwrap_or_default() > self.cfg.timeout + HOLD_GRACE;
            let gone = record.is_some() && file.try_lock().is_ok();
            // A claim may have renamed a new marker over this one since the open.
            if !(gone || overdue) || !same_file(&file, &held) {
                continue;
            }
            tracing::warn!(tile = %tile.label(), overdue, "bake failed, its baker died during it");
            self.quarantine.record_failure(&tile);
            let _ = std::fs::remove_file(held);
        }
    }

    fn recently_baked(&self, tile: &TileKey) -> bool {
        self.recent
            .lock()
            .get(tile)
            .is_some_and(|at| at.elapsed() < BAKE_COOLDOWN)
    }

    fn record_baked(&self, tile: TileKey) {
        let mut recent = self.recent.lock();
        if recent.len() >= MAX_RECENT_BAKES {
            recent.retain(|_, at| at.elapsed() < BAKE_COOLDOWN);
        }
        recent.insert(tile, std::time::Instant::now());
    }

    /// The worker, a fleet-wide job: it bakes in the process holding the
    /// `imposters-bake` lease and stands down in an API replica.
    pub fn spawn_worker(self: &Arc<Self>, jobs: &crate::jobs::Jobs) {
        let this = self.clone();
        jobs.spawn_leased("imposters-bake", move |ctx| {
            let this = this.clone();
            async move {
                this.worker(ctx.cancel).await;
                Ok(())
            }
        });
    }

    pub fn enqueue(&self, tile: TileKey) -> bool {
        if self.recently_baked(&tile) {
            return false;
        }
        let name = marker_name(&tile);
        if self.inflight.join(&name).exists() {
            return false;
        }
        if markers(&self.wanted).len() >= self.cfg.queue_depth {
            return false;
        }
        let created = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.wanted.join(&name));
        if created.is_err() {
            return false;
        }
        self.notify.notify_one();
        true
    }

    pub fn snapshot(&self) -> (Vec<TileKey>, Option<TileKey>) {
        let queue = markers(&self.wanted).into_iter().map(|(t, _)| t).collect();
        let inflight = markers(&self.inflight).into_iter().map(|(t, _)| t).next();
        (queue, inflight)
    }

    async fn worker(self: Arc<Self>, cancel: CancellationToken) {
        loop {
            self.reclaim();
            let Some((tile, wanted, claim)) = self.claim_next() else {
                tokio::select! {
                    _ = self.notify.notified() => {}
                    _ = tokio::time::sleep(self.cfg.poll) => {}
                    _ = cancel.cancelled() => return,
                }
                continue;
            };
            if self.quarantine.is_quarantined(&tile) {
                tracing::info!(tile = %tile.label(), "bake suppressed, tile quarantined");
            } else if self.recently_baked(&tile) {
                tracing::info!(tile = %tile.label(), "bake suppressed, tile baked recently");
            } else if let Err(reason) = realm_ready(&self.http, &self.cfg.server).await {
                tracing::info!(tile = %tile.label(), %reason, "bake deferred, realm not ready");
            } else {
                let outcome = tokio::select! {
                    result = run_bake(&self.cfg, self.store.clone(), tile) => result,
                    _ = cancel.cancelled() => {
                        self.requeue(&tile, &wanted, &claim);
                        return;
                    }
                };
                match outcome {
                    Ok(count) => {
                        tracing::info!(tile = %tile.label(), count, "bake harvested");
                        self.quarantine.record_success(&tile);
                        self.record_baked(tile);
                    }
                    Err(e) => {
                        tracing::warn!(tile = %tile.label(), error = %format!("{e:#}"), "bake failed");
                        self.quarantine.record_failure(&tile);
                    }
                }
            }
            if self.still_ours(&claim) {
                let _ = std::fs::remove_file(&claim.held);
            } else {
                tracing::warn!(tile = %tile.label(), "bake marker taken by another holder, left to it");
            }
        }
    }
}

/// The client that asks the realm whether it is ready: built as every
/// upstream client is (`dcl_http::HttpClientCfg`), so a reserved name
/// such as `realm.localhost` never reaches the system resolver.
fn realm_client() -> reqwest::Client {
    dcl_http::http_client(
        "imposters-realm",
        &dcl_http::HttpClientCfg::default()
            .with_total_timeout(Duration::from_secs(10))
            .following_redirects(10),
    )
}

/// The renderer gives up on a realm whose `/about` is not a 200.
async fn realm_ready(http: &reqwest::Client, server: &str) -> Result<(), String> {
    let url = format!("{}/about", server.trim_end_matches('/'));
    match http.get(&url).send().await {
        Ok(resp) if resp.status() == reqwest::StatusCode::OK => Ok(()),
        Ok(resp) => Err(format!("{url} answered {}", resp.status())),
        Err(e) => Err(format!("{url}: {e}")),
    }
}

pub fn bake_args(tile: TileKey, cfg: &BakeConfig, staging: &Path) -> Vec<String> {
    let extent = 1i32 << tile.level;
    let half = extent / 2;
    let mut args = vec!["--server".to_string(), cfg.server.clone()];
    if !cfg.content_server.is_empty() {
        args.push("--content-server".to_string());
        args.push(cfg.content_server.clone());
    }
    if !cfg.sdk6_adaption_layer.is_empty() {
        args.push("--sdk6-adaption-layer".to_string());
        args.push(cfg.sdk6_adaption_layer.clone());
    }
    // the renderer resolves no tile without an imposter store to key its cache by; with
    // --no-download it never fetches from it, so this node's own store names it
    args.extend([
        "--imposter-url-base".to_string(),
        format!("{}/bvimposters", cfg.server.trim_end_matches('/')),
        "--location".to_string(),
        format!("{},{}", tile.x + half, tile.y + half),
        "--range".to_string(),
        half.max(1).to_string(),
        "--levels".to_string(),
        tile.level.to_string(),
        "--threads".to_string(),
        "4".to_string(),
        "--no-download".to_string(),
        "--zip-output".to_string(),
        staging.display().to_string(),
    ]);
    args
}

/// Kills the process group a bake child leads (`process_group(0)`).
#[cfg(unix)]
#[allow(unsafe_code, reason = "libc killpg on the bake process group")]
fn kill_group(pid: u32) {
    let Ok(pgid) = i32::try_from(pid) else {
        tracing::warn!(
            pid,
            "bake process id is out of range; not killing its group"
        );
        return;
    };
    // SAFETY: killpg takes plain integers and touches no memory.
    unsafe {
        libc::killpg(pgid, libc::SIGKILL);
    }
}

pub async fn run_bake(cfg: &BakeConfig, store: Arc<FileCache>, tile: TileKey) -> Result<usize> {
    let staging = store
        .tmp_dir()
        .join(format!("bake-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir_all(&staging)
        .await
        .with_context(|| format!("creating {}", staging.display()))?;

    let mut argv: Vec<String> = cfg.wrapper.split_whitespace().map(String::from).collect();
    argv.push(cfg.bin.clone());
    argv.extend(bake_args(tile, cfg, &staging));
    let program = argv.remove(0);

    tracing::info!(tile = %tile.label(), %program, args = ?argv, "bake starting");
    let log_path = staging.join("impost.log");
    let log = std::fs::File::create(&log_path)
        .with_context(|| format!("creating {}", log_path.display()))?;
    let log_err = log.try_clone().context("cloning the bake log handle")?;
    let mut cmd = tokio::process::Command::new(&program);
    cmd.args(&argv)
        .env("XDG_DATA_HOME", staging.join("xdg/data"))
        .env("XDG_CACHE_HOME", staging.join("xdg/cache"))
        .env("XDG_CONFIG_HOME", staging.join("xdg/config"))
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));
    #[cfg(unix)]
    cmd.process_group(0);
    cmd.kill_on_drop(true);
    let spawned = cmd.spawn();
    // The command holds the log handles until it drops; close them here as before.
    drop(cmd);
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(e).with_context(|| format!("spawning {program}"));
        }
    };
    #[cfg(unix)]
    let pid = child.id();

    let status = match tokio::time::timeout(cfg.timeout, child.wait()).await {
        Ok(waited) => waited.context("waiting for bake process")?,
        Err(_) => {
            #[cfg(unix)]
            if let Some(pid) = pid {
                kill_group(pid);
            }
            // No process groups here: kill the child itself.
            #[cfg(not(unix))]
            let _ = child.kill().await;
            let _ = child.wait().await;
            let tail = log_tail(&log_path).await;
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Err(anyhow!("bake timed out after {:?}{tail}", cfg.timeout));
        }
    };
    if !status.success() {
        let tail = log_tail(&log_path).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        return Err(anyhow!("bake exited with {status}{tail}"));
    }

    let harvested = {
        let store = store.clone();
        let staging = staging.clone();
        tokio::task::spawn_blocking(move || harvest(&store, &staging, tile.level))
            .await
            .context("harvest task")??
    };
    let _ = tokio::fs::remove_dir_all(&staging).await;
    if harvested == 0 {
        return Err(anyhow!("bake produced no harvestable zips"));
    }
    let _ = tokio::task::spawn_blocking(move || store.evict_pass()).await;
    Ok(harvested)
}

/// Lands every verified zip under `staging/imposters/realms/*/{0..=max_level}/`.
/// The renderer's last lines, for the failure it caused.
async fn log_tail(path: &Path) -> String {
    let Ok(text) = tokio::fs::read_to_string(path).await else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().rev().take(3).collect();
    if lines.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = lines.into_iter().rev().collect();
    format!("; impost: {}", lines.join(" | "))
}

fn harvest(store: &FileCache, staging: &Path, max_level: u8) -> Result<usize> {
    let mut count = 0;
    let realms_root = staging.join("imposters").join("realms");
    let Ok(realms) = std::fs::read_dir(&realms_root) else {
        return Ok(0);
    };
    for realm in realms.flatten() {
        if !realm.path().is_dir() {
            continue;
        }
        for level in 0..=max_level {
            let Ok(rd) = std::fs::read_dir(realm.path().join(level.to_string())) else {
                continue;
            };
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(key) = parse_zip_request(&level.to_string(), &name) else {
                    continue;
                };
                let Ok(bytes) = std::fs::read(entry.path()) else {
                    continue;
                };
                if let Err(e) = zips::verify_zip(&bytes, &key) {
                    tracing::warn!(file = %name, error = %e, "harvest zip failed verification");
                    continue;
                }
                let Some(target) = store.path(&key.rel()) else {
                    continue;
                };
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::rename(entry.path(), &target)?;
                count += 1;
            }
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filecache::tests::{TempDir, tempdir};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    fn test_cfg(bin: &str) -> BakeConfig {
        BakeConfig {
            // Through sh, not exec: exec of the just-written script fails with
            // ETXTBSY while a sibling test's forked child still holds its write fd.
            wrapper: "/bin/sh".to_string(),
            bin: bin.to_string(),
            server: "https://catalyst.example".to_string(),
            content_server: "http://localhost:5141".to_string(),
            sdk6_adaption_layer: String::new(),
            timeout: Duration::from_secs(30),
            queue_depth: 1,
            poll: POLL,
        }
    }

    #[test]
    fn production_bake_poll_is_five_seconds() {
        assert_eq!(POLL, Duration::from_secs(5));
    }

    #[cfg(unix)]
    fn write_script(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    fn store(dir: &TempDir) -> Arc<FileCache> {
        let store = Arc::new(FileCache::new(dir.0.join("root"), u64::MAX));
        store.init().unwrap();
        store
    }

    fn staging_entries(store: &FileCache) -> usize {
        std::fs::read_dir(store.tmp_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("bake-"))
            .count()
    }

    #[test]
    fn args_for_level_zero() {
        let cfg = test_cfg("/bin/impost");
        let tile = TileKey::new(0, 7, -3).unwrap();
        let args = bake_args(tile, &cfg, Path::new("/s/j1"));
        assert_eq!(
            args,
            vec![
                "--server",
                "https://catalyst.example",
                "--content-server",
                "http://localhost:5141",
                "--imposter-url-base",
                "https://catalyst.example/bvimposters",
                "--location",
                "7,-3",
                "--range",
                "1",
                "--levels",
                "0",
                "--threads",
                "4",
                "--no-download",
                "--zip-output",
                "/s/j1"
            ]
        );
    }

    #[test]
    fn empty_content_server_is_omitted() {
        let mut cfg = test_cfg("/bin/impost");
        cfg.content_server = String::new();
        let tile = TileKey::new(0, 7, -3).unwrap();
        let args = bake_args(tile, &cfg, Path::new("/s/j1"));
        assert!(!args.contains(&"--content-server".to_string()));
        assert!(!args.contains(&"--sdk6-adaption-layer".to_string()));
        assert_eq!(args[2], "--imposter-url-base");
    }

    #[test]
    fn the_adaption_layer_is_passed_when_set() {
        let mut cfg = test_cfg("/bin/impost");
        cfg.sdk6_adaption_layer = "http://127.0.0.1:5235/layer.js".to_string();
        let args = bake_args(TileKey::new(0, 7, -3).unwrap(), &cfg, Path::new("/s/j1"));
        assert_eq!(
            args[4..6],
            ["--sdk6-adaption-layer", "http://127.0.0.1:5235/layer.js"]
        );
    }

    #[test]
    fn args_for_level_two() {
        let cfg = test_cfg("/bin/impost");
        let tile = TileKey::new(2, -64, -128).unwrap();
        let args = bake_args(tile, &cfg, Path::new("/s/j2"));
        assert_eq!(args[7], "-62,-126");
        assert_eq!(args[9], "2");
        assert_eq!(args[11], "2");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn fake_bake_harvests_all_levels() {
        let dir = tempdir("bake-harvest");
        let store = store(&dir);
        let fixtures = dir.0.join("fixtures");
        std::fs::create_dir_all(&fixtures).unwrap();
        std::fs::write(
            fixtures.join("2,4.777.zip"),
            zips::test_zip_bytes(2, 4, 777),
        )
        .unwrap();
        std::fs::write(
            fixtures.join("2,4.888.zip"),
            zips::test_zip_bytes(2, 4, 888),
        )
        .unwrap();
        std::fs::write(
            fixtures.join("3,5.999.zip"),
            zips::test_zip_bytes(3, 5, 999),
        )
        .unwrap();
        let body = format!(
            "out=\"\"\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--zip-output\" ]; then out=\"$2\"; fi\n  shift\ndone\nmkdir -p \"$out/imposters/realms/enc/0\" \"$out/imposters/realms/enc/1\"\ncp '{f}/2,4.777.zip' \"$out/imposters/realms/enc/1/\"\ncp '{f}/2,4.888.zip' \"$out/imposters/realms/enc/0/\"\ncp '{f}/3,5.999.zip' \"$out/imposters/realms/enc/0/\"",
            f = fixtures.display()
        );
        let script = write_script(&dir.0, "fake-impost.sh", &body);
        let tile = TileKey::new(1, 2, 4).unwrap();
        let harvested = run_bake(&test_cfg(&script), store.clone(), tile)
            .await
            .unwrap();
        assert_eq!(harvested, 3);
        assert!(store.store_dir().join("1").join("2,4.777.zip").exists());
        assert!(store.store_dir().join("0").join("2,4.888.zip").exists());
        assert!(store.store_dir().join("0").join("3,5.999.zip").exists());
        assert_eq!(staging_entries(&store), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failing_bin_is_an_error() {
        let dir = tempdir("bake-fail");
        let store = store(&dir);
        let script = write_script(&dir.0, "fail.sh", "echo no realm >&2; exit 1");
        let err = run_bake(
            &test_cfg(&script),
            store.clone(),
            TileKey::new(0, 0, 0).unwrap(),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().ends_with("; impost: no realm"), "{err}");
        assert_eq!(staging_entries(&store), 0);
    }

    #[tokio::test]
    async fn missing_bin_is_an_error_and_cleans_staging() {
        let dir = tempdir("bake-missing");
        let store = store(&dir);
        let cfg = test_cfg(&dir.0.join("no-such-bin").display().to_string());
        assert!(
            run_bake(&cfg, store.clone(), TileKey::new(0, 0, 0).unwrap())
                .await
                .is_err()
        );
        assert_eq!(staging_entries(&store), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_the_bake_and_cleans_staging() {
        let dir = tempdir("bake-timeout");
        let store = store(&dir);
        let script = write_script(&dir.0, "hang.sh", "exec sleep 60");
        let mut cfg = test_cfg(&script);
        cfg.timeout = Duration::from_millis(200);
        let err = run_bake(&cfg, store.clone(), TileKey::new(0, 0, 0).unwrap())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("timed out"),
            "expected the timeout error, got: {err:#}"
        );
        assert_eq!(staging_entries(&store), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn empty_harvest_is_an_error() {
        let dir = tempdir("bake-empty");
        let store = store(&dir);
        let script = write_script(&dir.0, "noop.sh", "exit 0");
        assert!(
            run_bake(
                &test_cfg(&script),
                store.clone(),
                TileKey::new(0, 0, 0).unwrap()
            )
            .await
            .is_err()
        );
        assert_eq!(staging_entries(&store), 0);
    }

    #[tokio::test]
    async fn queue_coalesces_and_bounds() {
        let dir = tempdir("bake-queue");
        let store = store(&dir);
        let quarantine = Arc::new(Quarantine::load(dir.0.join("quarantine.json"), 3, 86400));
        let queue = BakeQueue::new(test_cfg("/bin/true"), store, quarantine);
        let a = TileKey::new(0, 0, 0).unwrap();
        let b = TileKey::new(0, 1, 0).unwrap();
        assert!(queue.enqueue(a));
        assert!(!queue.enqueue(a));
        assert!(!queue.enqueue(b));
        let (pending, inflight) = queue.snapshot();
        assert_eq!(pending, vec![a]);
        assert_eq!(inflight, None);
    }

    #[tokio::test]
    async fn a_recently_baked_tile_is_not_queued_again() {
        let dir = tempdir("bake-cooldown");
        let store = store(&dir);
        let quarantine = Arc::new(Quarantine::load(dir.0.join("quarantine.json"), 3, 86400));
        let mut cfg = test_cfg("/bin/true");
        cfg.queue_depth = 4;
        let queue = BakeQueue::new(cfg, store, quarantine);
        let baked = TileKey::new(0, 0, 0).unwrap();
        let other = TileKey::new(0, 1, 0).unwrap();
        queue.record_baked(baked);
        assert!(!queue.enqueue(baked));
        assert!(queue.enqueue(other));
    }

    fn queue(dir: &TempDir, max_failures: u32) -> (Arc<BakeQueue>, Arc<Quarantine>) {
        let quarantine = Arc::new(Quarantine::load(
            dir.0.join("quarantine.json"),
            max_failures,
            86400,
        ));
        let queue = BakeQueue::new(test_cfg("/bin/true"), store(dir), quarantine.clone());
        (queue, quarantine)
    }

    impl BakeQueue {
        /// A wanted marker for a tile that already has a held one, as a miss
        /// racing the holder's release leaves.
        fn enqueue_unchecked(&self, tile: &TileKey) -> bool {
            std::fs::write(self.wanted.join(marker_name(tile)), b"").is_ok()
        }
    }

    fn hold(queue: &BakeQueue, tile: &TileKey, record: &str) -> PathBuf {
        let held = queue.inflight.join(marker_name(tile));
        std::fs::write(&held, record).unwrap();
        held
    }

    #[test]
    fn a_marker_whose_holder_is_gone_is_reclaimed() {
        let dir = tempdir("bake-gone");
        let (queue, quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 1, 2).unwrap();
        let held = hold(&queue, &tile, &holder_record("other", SystemTime::now()));
        queue.reclaim();
        assert!(!held.exists());
        assert!(quarantine.is_quarantined(&tile));
    }

    #[test]
    fn a_marker_a_live_holder_keeps_is_left_until_overdue() {
        let dir = tempdir("bake-live");
        let (queue, quarantine) = queue(&dir, 1);
        let wanted_tile = TileKey::new(0, 3, 4).unwrap();
        assert!(queue.enqueue(wanted_tile));
        let other = BakeQueue::new(
            test_cfg("/bin/true"),
            queue.store.clone(),
            quarantine.clone(),
        );
        let wanted = queue.wanted.join(marker_name(&wanted_tile));
        let claim = other.claim(&wanted_tile, &wanted).unwrap();
        let held = claim.held.clone();
        queue.reclaim();
        assert!(held.exists(), "a locked, fresh marker is its holder's");
        assert!(other.still_ours(&claim) && !queue.still_ours(&claim));
        assert!(!quarantine.is_quarantined(&wanted_tile));

        let overdue = SystemTime::now() - queue.cfg.timeout - HOLD_GRACE - Duration::from_secs(1);
        std::fs::write(&held, holder_record(&other.token, overdue)).unwrap();
        queue.reclaim();
        assert!(!held.exists(), "an overdue marker is reclaimed");
        assert!(quarantine.is_quarantined(&wanted_tile));
        drop(claim);
    }

    #[test]
    fn a_wanted_marker_another_holder_locked_is_skipped_not_dropped() {
        let dir = tempdir("bake-contended");
        let (queue, _quarantine) = queue(&dir, 1);
        let busy = TileKey::new(0, 1, 1).unwrap();
        assert!(queue.enqueue(busy));
        let busy_marker = queue.wanted.join(marker_name(&busy));
        let other = std::fs::File::open(&busy_marker).unwrap();
        other.try_lock().unwrap();
        assert!(queue.claim_next().is_none());
        assert!(busy_marker.exists(), "a contended marker is kept");

        let wanted: Vec<TileKey> = (2..4).map(|x| TileKey::new(0, x, 1).unwrap()).collect();
        for tile in &wanted {
            std::fs::write(queue.wanted.join(marker_name(tile)), b"").unwrap();
        }
        let (tile, _, claim) = queue.claim_next().unwrap();
        assert_ne!(tile, busy, "the next marker is taken instead");
        assert!(queue.still_ours(&claim));
        assert!(busy_marker.exists());
        drop(other);
    }

    /// A marker removed and queued again after it was opened is another
    /// file: a lock on the old one says nothing about the new one.
    #[test]
    fn a_marker_queued_again_since_it_was_opened_is_another_file() {
        let dir = tempdir("bake-requeued-inode");
        let (queue, _quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 3, 3).unwrap();
        assert!(queue.enqueue(tile));
        let marker = queue.wanted.join(marker_name(&tile));
        let opened = std::fs::File::open(&marker).unwrap();
        assert!(same_file(&opened, &marker));
        // Keep the old inode alive so the new marker cannot reuse its number.
        std::fs::remove_file(&marker).unwrap();
        assert!(!same_file(&opened, &marker), "a removed marker is gone");
        assert!(queue.enqueue(tile));
        assert!(
            !same_file(&opened, &marker),
            "the new marker is another file"
        );
    }

    /// A claim renamed over a held marker since `reclaim` would have opened
    /// it: the old holder's unlocked file must not cost the new marker.
    #[test]
    fn a_claimed_marker_that_replaced_a_dead_one_is_not_reclaimed() {
        let dir = tempdir("bake-replaced");
        let (queue, quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 4, 4).unwrap();
        let held = hold(&queue, &tile, &holder_record("dead", SystemTime::now()));
        let stale = std::fs::File::open(&held).unwrap();
        assert!(queue.enqueue_unchecked(&tile));
        let claim = queue
            .claim(&tile, &queue.wanted.join(marker_name(&tile)))
            .unwrap();
        assert!(stale.try_lock().is_ok(), "the replaced file is unlocked");
        assert!(!same_file(&stale, &held), "and is no longer the marker");
        queue.reclaim();
        assert!(held.exists(), "the live marker is kept");
        assert!(!quarantine.is_quarantined(&tile));
        drop(claim);
    }

    #[test]
    fn a_cancelled_bake_goes_back_to_the_queue_at_its_old_age() {
        let dir = tempdir("bake-requeue");
        let (queue, _quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 6, 6).unwrap();
        assert!(queue.enqueue(tile));
        let wanted = queue.wanted.join(marker_name(&tile));
        let queued = SystemTime::now() - Duration::from_secs(600);
        std::fs::File::options()
            .write(true)
            .open(&wanted)
            .unwrap()
            .set_modified(queued)
            .unwrap();
        let queued = std::fs::metadata(&wanted).unwrap().modified().unwrap();

        let claim = queue.claim(&tile, &wanted).unwrap();
        assert!(queue.requeue(&tile, &wanted, &claim));
        assert!(!claim.held.exists());
        assert_eq!(
            std::fs::metadata(&wanted).unwrap().modified().unwrap(),
            queued
        );
    }

    #[test]
    fn a_cancelled_bake_whose_marker_another_holder_took_is_not_requeued() {
        let dir = tempdir("bake-requeue-taken");
        let (queue, _quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 7, 7).unwrap();
        assert!(queue.enqueue(tile));
        let wanted = queue.wanted.join(marker_name(&tile));
        let claim = queue.claim(&tile, &wanted).unwrap();
        std::fs::write(&claim.held, holder_record("other", SystemTime::now())).unwrap();
        assert!(!queue.requeue(&tile, &wanted, &claim));
        assert!(claim.held.exists() && !wanted.exists());
    }

    /// A marker whose record could not be written is still its claimer's,
    /// by the file it locked.
    #[test]
    fn a_claim_without_a_record_is_still_its_holders() {
        let dir = tempdir("bake-no-record");
        let (queue, _quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 8, 8).unwrap();
        assert!(queue.enqueue(tile));
        let claim = queue
            .claim(&tile, &queue.wanted.join(marker_name(&tile)))
            .unwrap();
        claim.lock.set_len(0).unwrap();
        assert!(queue.still_ours(&claim));
        std::fs::remove_file(&claim.held).unwrap();
        std::fs::write(&claim.held, b"").unwrap();
        assert!(
            !queue.still_ours(&claim),
            "another file under the name is not"
        );
    }

    #[test]
    fn a_marker_without_a_record_goes_by_age() {
        let dir = tempdir("bake-legacy");
        let (queue, quarantine) = queue(&dir, 1);
        let tile = TileKey::new(0, 5, 6).unwrap();
        let held = hold(&queue, &tile, "");
        queue.reclaim();
        assert!(held.exists(), "a fresh marker without a record is left");
        let old = SystemTime::now() - queue.cfg.timeout - HOLD_GRACE - Duration::from_secs(1);
        std::fs::File::options()
            .write(true)
            .open(&held)
            .unwrap()
            .set_modified(old)
            .unwrap();
        queue.reclaim();
        assert!(!held.exists());
        assert!(quarantine.is_quarantined(&tile));
    }

    #[tokio::test]
    async fn a_tile_its_baker_died_holding_counts_as_a_failure() {
        let dir = tempdir("bake-dead");
        let (queue, quarantine) = queue(&dir, 1);
        let tile = TileKey::new(1, 2, -4).unwrap();
        hold(&queue, &tile, &holder_record("dead", SystemTime::now()));
        assert_eq!(queue.snapshot().1, Some(tile));
        let jobs = crate::jobs::Jobs::new();
        queue.spawn_worker(&jobs);
        assert!(
            crate::shared::test_wait::until(async || quarantine.is_quarantined(&tile)).await,
            "the dead baker's tile was never quarantined"
        );
        assert_eq!(queue.snapshot(), (Vec::new(), None));
    }

    #[test]
    fn markers_name_their_tile() {
        let tile = TileKey::new(2, -4, 8).unwrap();
        assert_eq!(parse_marker(&marker_name(&tile)), Some(tile));
        assert_eq!(parse_marker("2,-4"), None);
        assert_eq!(parse_marker("1,1,0"), None, "not level-aligned");
    }

    #[tokio::test]
    async fn a_realm_that_is_not_ready_is_not_baked_against() {
        let status = Arc::new(Mutex::new(axum::http::StatusCode::SERVICE_UNAVAILABLE));
        let answer = status.clone();
        let app = axum::Router::new().route(
            "/about",
            axum::routing::get(move || {
                let answer = answer.clone();
                async move { *answer.lock().unwrap() }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = format!(
            "http://realm.localhost:{}",
            listener.local_addr().unwrap().port()
        );
        tokio::spawn(async move { axum::serve(listener, app).await });
        let http = realm_client();
        let reason = realm_ready(&http, &server).await.unwrap_err();
        assert!(reason.contains("503"), "{reason}");
        *status.lock().unwrap() = axum::http::StatusCode::OK;
        realm_ready(&http, &format!("{server}/")).await.unwrap();
    }

    /// The realm probe answers a reserved name itself, as every built client
    /// does: an island's `.invalid` realm never becomes a DNS query.
    #[tokio::test]
    async fn the_realm_probe_resolves_no_reserved_name_through_dns() {
        let err = realm_client()
            .get("http://realm.invalid/about")
            .send()
            .await
            .unwrap_err();
        let mut chain = Vec::new();
        let mut source: Option<&dyn std::error::Error> = Some(&err);
        while let Some(e) = source {
            chain.push(e.to_string());
            source = e.source();
        }
        assert!(chain.iter().any(|e| e.contains("RFC 6761")), "{chain:?}");
    }
}
