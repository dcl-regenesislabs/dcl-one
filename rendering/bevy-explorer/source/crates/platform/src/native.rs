use crate::{default_color_grading, scatter_bloom, BLOOM_SCATTER};
use async_tungstenite::{async_std::ConnectStream, WebSocketStream};
use bevy::{
    core_pipeline::tonemapping::{DebandDither, Tonemapping},
    ecs::bundle::Bundle,
    pbr::ShadowFilteringMethod,
};
use futures_util::{
    sink::SinkExt,
    stream::{SplitSink, SplitStream},
    StreamExt,
};
use serde::Serialize;
pub use tungstenite::client::IntoClientRequest;

pub(crate) use crate::devtools::Trace;

pub mod deeplink;
mod dm_history;
pub use dm_history::*;

pub struct WebSocket {
    inner: WebSocketStream<ConnectStream>,
}

impl WebSocket {
    pub async fn send(&mut self, item: tungstenite::Message) -> Result<(), anyhow::Error> {
        self.inner.send(item).await.map_err(|e| anyhow::anyhow!(e))
    }

    pub async fn next(&mut self) -> Option<Result<tungstenite::Message, anyhow::Error>> {
        self.inner
            .next()
            .await
            .map(|result| result.map_err(|e| anyhow::anyhow!(e)))
    }

    pub fn split(self) -> (WebSocketSplitSink, WebSocketSplitStream) {
        let (w, r) = self.inner.split();
        (
            WebSocketSplitSink { inner: w },
            WebSocketSplitStream { inner: r },
        )
    }
}

pub struct WebSocketSplitSink {
    inner: SplitSink<WebSocketStream<ConnectStream>, tungstenite::Message>,
}

impl WebSocketSplitSink {
    pub async fn send(&mut self, item: tungstenite::Message) -> Result<(), anyhow::Error> {
        self.inner.send(item).await.map_err(|e| anyhow::anyhow!(e))
    }
}

pub struct WebSocketSplitStream {
    inner: SplitStream<WebSocketStream<ConnectStream>>,
}

impl WebSocketSplitStream {
    pub async fn next(&mut self) -> Option<Result<tungstenite::Message, anyhow::Error>> {
        self.inner
            .next()
            .await
            .map(|result| result.map_err(|e| anyhow::anyhow!(e)))
    }
}

pub async fn websocket<R>(request: R) -> Result<WebSocket, anyhow::Error>
where
    R: IntoClientRequest + Unpin,
{
    let (stream, _response) = async_tungstenite::async_std::connect_async(request).await?;
    Ok(WebSocket { inner: stream })
}

pub trait ReqwestBuilderExt {}

pub fn compat<F>(f: F) -> async_compat::Compat<F> {
    async_compat::Compat::new(f)
}

pub fn project_directories() -> Option<directories::ProjectDirs> {
    project_directories_for(std::env::var_os("DCL_PROFILE_DIR"))
}

fn project_directories_for(
    profile: Option<std::ffi::OsString>,
) -> Option<directories::ProjectDirs> {
    match profile {
        Some(profile) => {
            let profile = std::path::PathBuf::from(profile);
            assert!(
                profile.is_absolute(),
                "DCL_PROFILE_DIR must be an absolute path"
            );
            directories::ProjectDirs::from_path(profile)
        }
        None => directories::ProjectDirs::from("org", "decentraland", "BevyExplorer"),
    }
}

/// Writes the config file, whole or not at all: a failure is logged, and the file keeps what it
/// held. The file can hold a root key (`AppConfig::guest_root_key`), so a run that is killed
/// mid-write must not leave it truncated, and a failed write must not pass unseen.
pub fn write_config_file<T: Serialize>(config: &T) {
    let config_file = project_directories()
        .unwrap()
        .config_dir()
        .join("config.json");

    if let Some(folder) = config_file.parent() {
        if let Err(e) = std::fs::create_dir_all(folder) {
            bevy::log::error!("can't create {}: {e}", folder.display());
            return;
        }
    }
    let json = match serde_json::to_string(config) {
        Ok(json) => json,
        Err(e) => {
            bevy::log::error!("can't serialize {}: {e}", config_file.display());
            return;
        }
    };
    if let Err(e) = write_atomically(&config_file, json.as_bytes()) {
        bevy::log::error!("can't write {}: {e}", config_file.display());
    }
}

/// The contents of `name` in the config directory, empty when they are not text (a damaged file,
/// for the caller's parser to reject); `None` when there is no such file. Also removes
/// the temporary files that killed writes of `name` by other processes left behind
/// (`write_state_file`), once they are a minute old: no live write takes that long.
pub async fn read_state_file(name: &str) -> std::io::Result<Option<String>> {
    let dirs = project_directories().ok_or(std::io::ErrorKind::NotFound)?;
    remove_stale_temporaries(dirs.config_dir(), name);
    read_text(&dirs.config_dir().join(name))
}

fn read_text(path: &std::path::Path) -> std::io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8(bytes).unwrap_or_default())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Removes `name` from the config directory.
pub async fn remove_state_file(name: &str) -> std::io::Result<()> {
    let dirs = project_directories().ok_or(std::io::ErrorKind::NotFound)?;
    match std::fs::remove_file(dirs.config_dir().join(name)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Whether `write_state_file_at_exit` writes: natively, yes.
pub const STATE_FILE_WRITTEN_AT_EXIT: bool = true;

/// How long the exit write may hold up the quit.
const EXIT_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// At exit: waits for `pending`, an earlier write of `name`, then writes `contents` over it, both
/// within [`EXIT_WRITE_LIMIT`], so that a stuck disk cannot hang the quit. Past it, `TimedOut`;
/// the write goes on until the process ends, and the file keeps a whole earlier version.
pub fn write_state_file_at_exit(
    name: &str,
    contents: Option<Vec<u8>>,
    pending: Option<bevy::tasks::Task<std::io::Result<()>>>,
) -> std::io::Result<()> {
    let name = name.to_owned();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let pending = match pending {
            Some(pending) => bevy::tasks::block_on(pending),
            None => Ok(()),
        };
        let written = contents.map_or(Ok(()), |contents| {
            bevy::tasks::block_on(write_state_file(&name, &contents))
        });
        let _ = done.send(written.and(pending));
    });
    wait.recv_timeout(EXIT_WRITE_LIMIT)
        .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into()))
}

/// Replaces `name` in the config directory, whole or not at all (`write_atomically_through`).
/// The temporary file is named for this process, so another instance writing the same file never
/// removes or renames this one's partial write: the last whole write wins.
pub async fn write_state_file(name: &str, contents: &[u8]) -> std::io::Result<()> {
    let dirs = project_directories().ok_or(std::io::ErrorKind::NotFound)?;
    std::fs::create_dir_all(dirs.config_dir())?;
    let path = dirs.config_dir().join(name);
    let temporary = dirs
        .config_dir()
        .join(format!("{name}.{}.tmp", std::process::id()));
    write_atomically_through(&path, &temporary, contents)
}

fn remove_stale_temporaries(dir: &std::path::Path, name: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let own = format!("{name}.{}.tmp", std::process::id());
    let prefix = format!("{name}.");
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let is_temporary = file_name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .is_some_and(|pid| !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()));
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(60));
        if is_temporary && file_name != own && stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

mod client_logins;

fn login_queue_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub async fn client_logins_read() -> Result<String, String> {
    let dirs = project_directories().ok_or("no config directory")?;
    client_logins::read(dirs.config_dir(), login_queue_now())
}

pub async fn client_logins_write(json: String) -> Result<String, String> {
    let dirs = project_directories().ok_or("no config directory")?;
    client_logins::write(dirs.config_dir(), &json, login_queue_now())
}

/// `bytes` to `path` through a temporary file beside it that is renamed over it, so a reader (or
/// the next run after a kill) sees the old file or the new one, never a part. Nothing is synced to
/// disk, which would stall the frame that saves the settings: a killed process loses nothing it
/// wrote, a power cut can lose the latest write. The file is readable by its owner alone where
/// the platform has such modes (0600 on unix); on Windows it takes the user profile's access
/// rules, which exclude other users.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    write_atomically_through(path, std::path::Path::new(&temporary), bytes)
}

/// [`write_atomically`] through the given temporary file.
fn write_atomically_through(
    path: &std::path::Path,
    temporary: &std::path::Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;

    // a leftover of a killed write; `create_new` below never writes through a file or link
    // that is already there
    let _ = std::fs::remove_file(temporary);

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);

    // closed before the rename
    let written = options
        .open(temporary)
        .and_then(|mut file| file.write_all(bytes));
    match written.and_then(|()| std::fs::rename(temporary, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(temporary);
            Err(e)
        }
    }
}

#[derive(Default)]
pub struct AsyncRwLock<T>(tokio::sync::RwLock<T>);

impl<T> AsyncRwLock<T> {
    pub fn new(value: T) -> Self {
        Self(tokio::sync::RwLock::new(value))
    }

    pub async fn read(&self) -> tokio::sync::RwLockReadGuard<'_, T> {
        self.0.read().await
    }

    pub async fn write(&self) -> tokio::sync::RwLockWriteGuard<'_, T> {
        self.0.write().await
    }

    pub fn blocking_read(&self) -> tokio::sync::RwLockReadGuard<'_, T> {
        self.0.blocking_read()
    }

    pub fn blocking_write(&self) -> tokio::sync::RwLockWriteGuard<'_, T> {
        self.0.blocking_write()
    }

    pub fn try_read(
        &self,
    ) -> Result<tokio::sync::RwLockReadGuard<'_, T>, tokio::sync::TryLockError> {
        self.0.try_read()
    }

    pub fn try_write(
        &self,
    ) -> Result<tokio::sync::RwLockWriteGuard<'_, T>, tokio::sync::TryLockError> {
        self.0.try_write()
    }
}

pub fn platform_pointer_lock_requested() {}

/// Nothing outside the engine changes the grab natively.
pub fn platform_pointer_is_locked() -> Option<bool> {
    None
}

/// The OS language as a BCP-47 tag (`en-GB`).
pub fn system_language() -> Option<String> {
    sys_locale::get_locale()
}

pub fn default_camera_components() -> impl Bundle {
    (
        Tonemapping::AcesFitted,
        DebandDither::Enabled,
        default_color_grading(),
        scatter_bloom(BLOOM_SCATTER),
        ShadowFilteringMethod::Gaussian,
    )
}

// Persist a scene's composite. The destination is the active scene's project root, which the
// caller resolves (via `IpfsIo::local_project_root`) and passes in `scene_target` as `{root, …}`;
// we write straight to `<root>/assets/scene/main.composite` and return the path. A remote/deployed
// scene has no local root (`root` is null), so saving is refused — clone it locally to edit.
pub async fn save_scene_composite(
    _scene_hash: String,
    bytes: Vec<u8>,
    scene_target: String,
) -> Result<String, String> {
    let Some(path) = local_composite_path(&scene_target) else {
        return Err(
            "save is only supported for a local scene — clone it locally before editing"
                .to_string(),
        );
    };
    std::fs::write(&path, &bytes)
        .map(|_| path.display().to_string())
        .map_err(|e| format!("write failed ({}): {e}", path.display()))
}

// The local project root carried in the `scene_target` JSON (`{root, …}`, resolved by the caller
// via `IpfsIo::local_project_root` — which correctly decodes the dev server's standard-base64
// `b64-<path>-<machineId>` hashes). None for a remote/deployed scene, where `root` is null.
pub fn local_scene_root(scene_target: &str) -> Option<std::path::PathBuf> {
    let target: serde_json::Value = serde_json::from_str(scene_target).ok()?;
    let root = target.get("root")?.as_str()?;
    Some(std::path::PathBuf::from(root))
}

// The local target path under the scene's project root, else None.
fn local_composite_path(scene_target: &str) -> Option<std::path::PathBuf> {
    Some(
        local_scene_root(scene_target)?
            .join("assets")
            .join("scene")
            .join("main.composite"),
    )
}

// Write bytes into a local scene project at `rel_path` (relative to the project root), creating
// parent dirs. Used to persist imported assets into the edited scene so it renders on a normal
// (non-live) load. Err for a remote (non-local) scene.
pub async fn write_scene_file(
    _scene_hash: &str,
    rel_path: &str,
    bytes: &[u8],
    scene_target: &str,
) -> Result<(), String> {
    let Some(root) = local_scene_root(scene_target) else {
        return Err("not a local scene".to_string());
    };
    let dest = root.join(rel_path);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(&dest, bytes).map_err(|e| format!("write {}: {e}", dest.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A state file cut inside a multi-byte character reads back empty, for its parser to reject,
    // rather than as an error.
    #[test]
    fn a_state_file_that_is_not_text_reads_back_empty() {
        let dir = std::env::temp_dir().join(format!("state_file_lossy_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("queue.json");
        std::fs::write(&path, &"[\"café\"]".as_bytes()[..6]).unwrap();
        assert_eq!(read_text(&path).unwrap().unwrap(), "");
        assert_eq!(read_text(&dir.join("missing.json")).unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_isolated_profile_contains_every_persistent_directory() {
        let profile = std::env::temp_dir().join("isolated_explorer_profile");
        let dirs = project_directories_for(Some(profile.clone().into_os_string())).unwrap();
        // Windows keeps each kind in its own subdirectory (`<profile>\config`, `<profile>\data`);
        // every platform keeps them all inside the profile.
        for dir in [
            dirs.config_dir(),
            dirs.cache_dir(),
            dirs.data_dir(),
            dirs.data_local_dir(),
        ] {
            assert!(
                dir.starts_with(&profile),
                "{} is outside {}",
                dir.display(),
                profile.display()
            );
        }
    }

    #[test]
    #[should_panic(expected = "DCL_PROFILE_DIR must be an absolute path")]
    fn a_relative_profile_never_falls_back_to_personal_data() {
        project_directories_for(Some("relative-profile".into()));
    }

    fn directory(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("platform_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_write_makes_the_file_and_leaves_nothing_beside_it() {
        let dir = directory("makes");
        let path = dir.join("config.json");
        write_atomically(&path, b"{\"a\":1}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"a\":1}");
        assert_eq!(files(&dir), ["config.json"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_write_replaces_a_longer_file_whole() {
        let dir = directory("replaces");
        let path = dir.join("config.json");
        std::fs::write(&path, "x".repeat(10_000)).unwrap();
        write_atomically(&path, b"short").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
        assert_eq!(files(&dir), ["config.json"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_leftover_of_a_killed_write_is_replaced() {
        let dir = directory("leftover");
        let path = dir.join("config.json");
        std::fs::write(&path, "old").unwrap();
        std::fs::write(dir.join("config.json.tmp"), "half a wri").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(files(&dir), ["config.json"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_write_is_an_error_and_the_file_keeps_what_it_held() {
        let dir = directory("fails");
        let path = dir.join("config.json");
        std::fs::write(&path, "old").unwrap();
        // the temporary file's name is taken by a directory: nothing can be written there
        std::fs::create_dir(dir.join("config.json.tmp")).unwrap();
        assert!(write_atomically(&path, b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");

        // and a folder that is not there is an error too, not a silent loss
        assert!(write_atomically(&dir.join("missing").join("config.json"), b"new").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_readable_by_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = directory("mode");
        let path = dir.join("config.json");
        // a file that was world-readable is replaced by one that is not
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomically(&path, b"new").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
