//! The badge art served at `/badges/assets/{path}` from `BADGES_ASSETS_DIR`,
//! upstream's CDN layout (`<badge>[/<tier slot>]/{2d,3d}/<file>.png`) mirrored
//! there by the operator or uploaded through the admin `PUT` of the same
//! path. While the directory is set and `BADGES_PUBLIC_ASSET_BASE_URL` is
//! not, the catalog links its art here, at `PUBLIC_URL/badges/assets`; an
//! explicit base wins and must serve the same paths. Without the directory
//! the art links to upstream's CDN and nothing links here. No art is
//! embedded. Both routes go through one [`BadgeArt`] handle; the node volume
//! layout ADR names its shared mount `badge-art`.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

/// A relative path made of plain segments: no `..`, no absolute, no
/// backslashes, no NUL, so an override directory can never be escaped.
pub fn sanitize(path: &str) -> Option<&str> {
    let path = path.trim_start_matches('/');
    if path.is_empty() || path.contains('\\') || path.contains('\0') || path.contains("//") {
        return None;
    }
    if path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.'))
    {
        return None;
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b'.'))
    {
        return None;
    }
    Some(path)
}

fn content_type(path: &str) -> &'static str {
    match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("glb") => "model/gltf-binary",
        _ => "application/octet-stream",
    }
}

fn respond(path: &str, bytes: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type(path).to_string()),
            (header::CACHE_CONTROL, "public, max-age=86400".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        ],
        Body::from(bytes),
    )
        .into_response()
}

/// The PNG signature every uploaded file starts with.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Whether `bytes` is a PNG by its signature.
pub fn is_png(bytes: &[u8]) -> bool {
    bytes.starts_with(PNG_SIGNATURE)
}

/// The badge-art namespace (the node volume layout's `badge-art`): one root
/// directory, `BADGES_ASSETS_DIR`, under which a catalog path names a file
/// directly. Serving and the admin upload both go through this handle, so they
/// resolve a path the same way: [`sanitize`]d segments, every directory
/// beneath the root a real directory (a symbolic link there is refused, never
/// followed), and the file itself opened without following a link. The root
/// must already exist: a missing mount refuses publication instead of
/// creating a local directory that would vanish with the pod.
///
/// A publication writes a hidden temporary sibling with a unique name, syncs
/// it, renames it over the target and syncs the directory, so a reader on any
/// replica sharing the root sees the whole old file or the whole new one, and
/// concurrent publications of one path leave the last rename in place. The
/// importer (`tooling/migration/blobs.py`, `copy_art`) follows the same rules.
#[derive(Clone, Debug)]
pub struct BadgeArt {
    root: PathBuf,
    sync_dir: fn(&Path) -> io::Result<()>,
}

/// Why a publication was refused or not confirmed.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("invalid badge art path")]
    InvalidPath,
    #[error("the badge art directory {0} is missing or not a directory")]
    RootUnavailable(PathBuf),
    #[error("a directory on the badge art path is a link or a file")]
    Escapes,
    #[error("badge art not stored: {0}")]
    Io(#[from] io::Error),
    /// The file was renamed into place but its directory could not be synced,
    /// so the replacement may not survive a crash: not acknowledged as stored.
    #[error("badge art replaced but its directory sync failed: {0}")]
    NotDurable(io::Error),
}

impl BadgeArt {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            sync_dir: sync_directory,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file at `raw_path`, else 404 (a missing file or a refused path).
    pub async fn serve(&self, raw_path: &str) -> Response {
        let Some(path) = sanitize(raw_path) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let (root, owned) = (self.root.clone(), path.to_string());
        match tokio::task::spawn_blocking(move || read_beneath(&root, &owned)).await {
            Ok(Ok(bytes)) => respond(path, bytes),
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Publishes `bytes` at `raw_path`, whole or not at all. `Ok` only once the
    /// file and its directory entry are synced.
    pub async fn publish(&self, raw_path: &str, bytes: &[u8]) -> Result<(), PublishError> {
        let path = sanitize(raw_path).ok_or(PublishError::InvalidPath)?;
        let (art, path, bytes) = (self.clone(), path.to_string(), bytes.to_vec());
        tokio::task::spawn_blocking(move || art.publish_blocking(&path, &bytes))
            .await
            .map_err(|join| PublishError::Io(io::Error::other(join)))?
    }

    fn publish_blocking(&self, path: &str, bytes: &[u8]) -> Result<(), PublishError> {
        if !std::fs::metadata(&self.root).is_ok_and(|m| m.is_dir()) {
            return Err(PublishError::RootUnavailable(self.root.clone()));
        }
        let (name, directories) = split(path).ok_or(PublishError::InvalidPath)?;
        let mut parent = self.root.clone();
        for segment in directories {
            let next = parent.join(segment);
            match std::fs::create_dir(&next) {
                // the new entry is durable only once its parent is synced
                Ok(()) => (self.sync_dir)(&parent)?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            if !std::fs::symlink_metadata(&next).is_ok_and(|m| m.is_dir()) {
                return Err(PublishError::Escapes);
            }
            parent = next;
        }
        let target = parent.join(name);
        let temporary = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let written = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            no_follow(&mut options);
            let mut file = options.open(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&temporary, &target)
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
        (self.sync_dir)(&parent).map_err(PublishError::NotDurable)
    }

    #[cfg(test)]
    fn with_sync_dir(root: impl Into<PathBuf>, sync_dir: fn(&Path) -> io::Result<()>) -> Self {
        Self {
            root: root.into(),
            sync_dir,
        }
    }
}

fn sync_directory(path: &Path) -> io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

/// The file name and its directories of a sanitized path.
fn split(path: &str) -> Option<(&str, Vec<&str>)> {
    let mut segments: Vec<&str> = path.split('/').collect();
    let name = segments.pop()?;
    Some((name, segments))
}

#[cfg(unix)]
fn no_follow(options: &mut std::fs::OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt;
    // O_NONBLOCK keeps a FIFO planted at the path from stalling the open
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
}

#[cfg(not(unix))]
fn no_follow(_options: &mut std::fs::OpenOptions) {}

/// Reads the regular file at a sanitized `path` beneath `root` without
/// following a link anywhere beneath the root.
fn read_beneath(root: &Path, path: &str) -> io::Result<Vec<u8>> {
    let (name, directories) = split(path).ok_or_else(|| io::Error::other("empty path"))?;
    let mut parent = root.to_path_buf();
    for segment in directories {
        parent.push(segment);
        if !std::fs::symlink_metadata(&parent)?.is_dir() {
            return Err(io::Error::other("not a directory"));
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    no_follow(&mut options);
    let mut file = options.open(parent.join(name))?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-badges-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    async fn body(resp: Response) -> Vec<u8> {
        axum::body::to_bytes(resp.into_body(), 1 << 26)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn publish_writes_the_file_whole_and_leaves_no_temporary() {
        let dir = scratch("store");
        let art = BadgeArt::new(&dir);
        let png = [PNG_SIGNATURE, b"art"].concat();
        assert!(is_png(&png) && !is_png(b"GIF89a"));
        art.publish("traveler/starter/2d/normal.png", &png)
            .await
            .unwrap();
        art.publish("traveler/starter/2d/normal.png", &png)
            .await
            .unwrap();
        let folder = dir.join("traveler/starter/2d");
        assert_eq!(names(&folder), ["normal.png"]);
        assert_eq!(std::fs::read(folder.join("normal.png")).unwrap(), png);
        // a target that cannot be replaced (a directory) leaves no temporary
        std::fs::create_dir_all(folder.join("hrm.png/x")).unwrap();
        assert!(
            art.publish("traveler/starter/2d/hrm.png", &png)
                .await
                .is_err()
        );
        assert_eq!(names(&folder), ["hrm.png", "normal.png"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Two handles on one root stand for two replicas on the shared mount:
    /// each sees the other's replacement at the same path, and a reader during
    /// concurrent replacements only ever sees one whole version.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_handles_see_whole_file_replacements_at_one_path() {
        let dir = scratch("replicas");
        let (a, b) = (BadgeArt::new(&dir), BadgeArt::new(&dir));
        let path = "traveler/starter/2d/normal.png";
        let version = |n: u8| [PNG_SIGNATURE, &vec![n; 256 * 1024]].concat();

        a.publish(path, &version(1)).await.unwrap();
        assert_eq!(body(b.serve(path).await).await, version(1));
        b.publish(path, &version(2)).await.unwrap();
        assert_eq!(body(a.serve(path).await).await, version(2));

        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (b, done) = (b.clone(), done.clone());
            crate::shared::task::spawn_with(async move {
                let mut reads = 0;
                while !done.load(std::sync::atomic::Ordering::Acquire) {
                    let seen = body(b.serve(path).await).await;
                    assert_eq!(seen.len(), version(0).len(), "a partial file was served");
                    let fill = seen[PNG_SIGNATURE.len()];
                    assert!(
                        seen[PNG_SIGNATURE.len()..].iter().all(|&x| x == fill),
                        "two versions were mixed"
                    );
                    reads += 1;
                }
                reads
            })
        };
        let writers: Vec<_> = (3..19u8)
            .map(|n| {
                let art = if n % 2 == 0 { a.clone() } else { b.clone() };
                crate::shared::task::spawn_with(async move { art.publish(path, &version(n)).await })
            })
            .collect();
        for writer in writers {
            writer.await.unwrap().unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Release);
        assert!(reader.await.unwrap() > 0);
        let last = body(a.serve(path).await).await;
        assert_eq!(last, body(b.serve(path).await).await);
        assert!((3..19).contains(&last[PNG_SIGNATURE.len()]));
        assert_eq!(names(&dir.join("traveler/starter/2d")), ["normal.png"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_never_lead_outside_the_root() {
        let (dir, outside) = (scratch("root"), scratch("outside"));
        std::fs::create_dir_all(outside.join("2d")).unwrap();
        std::fs::write(outside.join("2d/secret.png"), b"secret").unwrap();
        std::fs::write(outside.join("secret.png"), b"secret").unwrap();
        let art = BadgeArt::new(&dir);
        let png = [PNG_SIGNATURE, b"art"].concat();

        // a linked directory on the path
        std::os::unix::fs::symlink(&outside, dir.join("evil")).unwrap();
        assert_eq!(
            art.serve("evil/2d/secret.png").await.status(),
            StatusCode::NOT_FOUND
        );
        assert!(matches!(
            art.publish("evil/2d/new.png", &png).await,
            Err(PublishError::Escapes)
        ));
        assert!(!outside.join("2d/new.png").exists());

        // a linked file: not served, and a publication replaces the link
        // itself, leaving its target untouched
        std::fs::create_dir_all(dir.join("traveler/2d")).unwrap();
        std::os::unix::fs::symlink(
            outside.join("secret.png"),
            dir.join("traveler/2d/normal.png"),
        )
        .unwrap();
        assert_eq!(
            art.serve("traveler/2d/normal.png").await.status(),
            StatusCode::NOT_FOUND
        );
        art.publish("traveler/2d/normal.png", &png).await.unwrap();
        assert_eq!(
            std::fs::read(outside.join("secret.png")).unwrap(),
            b"secret"
        );
        assert!(
            !std::fs::symlink_metadata(dir.join("traveler/2d/normal.png"))
                .unwrap()
                .is_symlink()
        );
        assert_eq!(body(art.serve("traveler/2d/normal.png").await).await, png);

        for bad in [
            "../outside/secret.png",
            "a/../../x.png",
            "/../x.png",
            ".x/y.png",
        ] {
            assert!(
                matches!(art.publish(bad, &png).await, Err(PublishError::InvalidPath)),
                "{bad}"
            );
            assert_eq!(
                art.serve(bad).await.status(),
                StatusCode::NOT_FOUND,
                "{bad}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[tokio::test]
    async fn a_failed_directory_sync_is_not_acknowledged() {
        let dir = scratch("unsynced");
        let png = [PNG_SIGNATURE, b"art"].concat();
        let refuse: fn(&Path) -> io::Result<()> = |_| Err(io::Error::other("sync refused"));
        let art = BadgeArt::with_sync_dir(&dir, refuse);
        // the new directories' entries cannot be made durable: nothing is published
        assert!(matches!(
            art.publish("traveler/2d/normal.png", &png).await,
            Err(PublishError::Io(_))
        ));
        assert!(!dir.join("traveler/2d/normal.png").exists());
        // with its directories in place, the file is renamed in but not confirmed
        std::fs::create_dir_all(dir.join("traveler/2d")).unwrap();
        assert!(matches!(
            art.publish("traveler/2d/normal.png", &png).await,
            Err(PublishError::NotDurable(_))
        ));
        assert_eq!(names(&dir.join("traveler/2d")), ["normal.png"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_missing_root_refuses_publication() {
        let dir = std::env::temp_dir().join(format!(
            "catalyst-badges-absent-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let art = BadgeArt::new(&dir);
        let png = [PNG_SIGNATURE, b"art"].concat();
        assert!(matches!(
            art.publish("traveler/2d/normal.png", &png).await,
            Err(PublishError::RootUnavailable(_))
        ));
        assert!(!dir.exists());
        assert_eq!(
            art.serve("traveler/2d/normal.png").await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn sanitize_refuses_traversal_and_odd_paths() {
        assert_eq!(
            sanitize("walkabout/2d/normal.png"),
            Some("walkabout/2d/normal.png")
        );
        assert_eq!(
            sanitize("/walkabout/2d/normal.png"),
            Some("walkabout/2d/normal.png")
        );
        for bad in [
            "../x.png",
            "a/../b.png",
            "a//b.png",
            "",
            ".hidden/x.png",
            "a\\b.png",
            "a/./b",
            "a b.png",
            "a%2fb",
        ] {
            assert_eq!(sanitize(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn serve_reads_the_mirror_directory_only() {
        let dir = scratch("assets");
        std::fs::create_dir_all(dir.join("traveler/starter/3d")).unwrap();
        std::fs::write(dir.join("traveler/starter/3d/basecolor.png"), b"mirrored").unwrap();
        let art = BadgeArt::new(&dir);
        let resp = art.serve("traveler/starter/3d/basecolor.png").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(resp.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(body(resp).await, b"mirrored");
        for missing in [
            "traveler/starter/2d/normal.png",
            "nope/2d/normal.png",
            "traveler/starter/3d",
            "../../etc/passwd",
        ] {
            assert_eq!(
                art.serve(missing).await.status(),
                StatusCode::NOT_FOUND,
                "{missing}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
