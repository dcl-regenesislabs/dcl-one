//! Single-flight per entity over the renderer: followers of an in-flight
//! render receive the leader's outcome, a bounded semaphore caps concurrent
//! renderer processes, and bounded negative memos remember profiles the
//! database did not hold and avatars the renderer could not draw complete.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use sqlx::PgPool;
use tokio::sync::{Semaphore, broadcast};

use super::cache::{ImageCache, ImageKind, ImageSource};
use super::render::{AvatarRenderer, RenderError};
use super::resolver::{ResolveResult, resolve_avatar};

#[derive(Clone, Debug)]
pub enum RenderOutcome {
    Rendered { body: Bytes, face: Bytes },
    NotFound,
    Failed(String),
}

const NOT_FOUND_TTL: Duration = Duration::from_secs(300);
/// A render work directory older than this was left by a render that never
/// cleaned up (its process was killed); far past any render's timeout.
const STALE_WORKDIR_AGE: Duration = Duration::from_secs(60 * 60);
const NOT_FOUND_MAX: usize = 65536;
const UNDRAWABLE_MESSAGE: &str =
    "the avatar renderer could not draw this avatar complete; not rendered again for a while";
/// How long an avatar the renderer could not draw complete is not rendered again.
const UNDRAWABLE_TTL: Duration = Duration::from_secs(300);

/// Bounded negative memo, for profiles the resolver reported missing and for avatars the
/// renderer could not draw complete.
struct MissMemo {
    map: Mutex<HashMap<String, Instant>>,
    ttl: Duration,
}

impl MissMemo {
    fn new(ttl: Duration) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            ttl,
        }
    }

    fn hit(&self, entity: &str) -> bool {
        self.map
            .lock()
            .get(entity)
            .copied()
            .is_some_and(|at| at.elapsed() < self.ttl)
    }

    fn record(&self, entity: &str) {
        let mut m = self.map.lock();
        if m.len() >= NOT_FOUND_MAX {
            m.retain(|_, at| at.elapsed() < self.ttl);
        }
        if m.len() < NOT_FOUND_MAX {
            m.insert(entity.to_string(), Instant::now());
        }
    }
}

struct Inner {
    inflight: Mutex<HashMap<String, broadcast::Sender<RenderOutcome>>>,
    not_found: MissMemo,
    /// Avatars whose last render exited non-zero without writing the pictures.
    undrawable: MissMemo,
    limiter: Semaphore,
    cache: ImageCache,
    pool: PgPool,
    renderer: AvatarRenderer,
    /// The content endpoint the renderer downloads wearables from: this node's own.
    content_base: String,
    workdir_root: std::path::PathBuf,
}

#[derive(Clone)]
pub struct RenderQueue {
    inner: Arc<Inner>,
}

impl RenderQueue {
    pub fn new(
        cache: ImageCache,
        pool: PgPool,
        renderer: AvatarRenderer,
        content_base: String,
        max_concurrent: usize,
        workdir_root: impl Into<std::path::PathBuf>,
    ) -> Self {
        let workdir_root = workdir_root.into();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let root = workdir_root.clone();
            runtime.spawn_blocking(move || sweep_stale_workdirs(&root, STALE_WORKDIR_AGE));
        }
        Self {
            inner: Arc::new(Inner {
                inflight: Mutex::new(HashMap::new()),
                not_found: MissMemo::new(NOT_FOUND_TTL),
                undrawable: MissMemo::new(UNDRAWABLE_TTL),
                limiter: Semaphore::new(max_concurrent.max(1)),
                cache,
                pool,
                renderer,
                content_base,
                workdir_root,
            }),
        }
    }

    pub async fn render_once(&self, entity: &str) -> RenderOutcome {
        if self.inner.not_found.hit(entity) {
            return RenderOutcome::NotFound;
        }
        if let Some(cached) = self.cached(entity).await {
            return cached;
        }
        if self.inner.undrawable.hit(entity) {
            return RenderOutcome::Failed(UNDRAWABLE_MESSAGE.into());
        }

        let (leader, mut rx, tx) = {
            let mut map = self.inner.inflight.lock();
            if let Some(existing) = map.get(entity) {
                (false, existing.subscribe(), existing.clone())
            } else {
                let (tx, rx) = broadcast::channel(1);
                map.insert(entity.to_string(), tx.clone());
                (true, rx, tx)
            }
        };

        if !leader {
            return match rx.recv().await {
                Ok(outcome) => outcome,
                Err(_) => Box::pin(self.render_once(entity)).await,
            };
        }

        let mut guard = InflightGuard {
            inner: Arc::clone(&self.inner),
            entity: entity.to_string(),
            tx,
            outcome: None,
        };

        let outcome = self.do_render(entity).await;
        guard.outcome = Some(outcome.clone());
        outcome
    }

    async fn cached(&self, entity: &str) -> Option<RenderOutcome> {
        let (body, face) = tokio::join!(
            self.inner.cache.get(entity, ImageKind::Body),
            self.inner.cache.get(entity, ImageKind::Face)
        );
        Some(RenderOutcome::Rendered {
            body: body?,
            face: face?,
        })
    }

    async fn do_render(&self, entity: &str) -> RenderOutcome {
        let _permit = match self.inner.limiter.acquire().await {
            Ok(p) => p,
            Err(_) => return RenderOutcome::Failed("render semaphore closed".into()),
        };

        let avatar = match resolve_avatar(&self.inner.pool, entity).await {
            ResolveResult::Avatar(v) => v,
            ResolveResult::NotFound => {
                self.inner.not_found.record(entity);
                return RenderOutcome::NotFound;
            }
            ResolveResult::Error(e) => {
                tracing::error!(entity = %entity, error = %e, "profile resolve failed");
                return RenderOutcome::Failed(format!("resolve: {e}"));
            }
        };

        // Unique per render: every pod runs as process 1 and the in-flight
        // guard is per process, so on a shared cache directory two processes
        // rendering one entity would otherwise share, and delete, one directory.
        let workdir = workdir_for(&self.inner.workdir_root, entity);

        let result = self
            .inner
            .renderer
            .render(entity, &avatar, &self.inner.content_base, &workdir)
            .await;

        let outcome = match result {
            Ok(out) => {
                let (body, face) = tokio::join!(
                    tokio::fs::read(&out.body_path),
                    tokio::fs::read(&out.face_path)
                );
                match (body, face) {
                    (Ok(b), Ok(f)) => {
                        keep_render(&self.inner.cache, entity, Bytes::from(b), Bytes::from(f)).await
                    }
                    _ => RenderOutcome::Failed("rendered png unreadable".into()),
                }
            }
            Err(e @ RenderError::NonZero { .. }) => {
                // the renderer ran and declined: the avatar cannot be drawn complete, and
                // would not be on the next poll either, each one a cold render through
                // the limiter
                tracing::error!(entity = %entity, error = %e, "avatar render failed; not rendered again for a while");
                self.inner.undrawable.record(entity);
                RenderOutcome::Failed(e.to_string())
            }
            Err(RenderError::OutputMissing { .. }) => {
                tracing::warn!(entity = %entity, "the avatar renderer produced no usable output");
                RenderOutcome::Failed("render produced no output".into())
            }
            Err(e) => {
                tracing::error!(entity = %entity, error = %e, "avatar render failed");
                RenderOutcome::Failed(e.to_string())
            }
        };

        let _ = tokio::fs::remove_dir_all(&workdir).await;
        outcome
    }
}

/// Caches a finished render and answers it. As the origin path, a render the
/// cache could not keep (a store-lock timeout included) is still served.
async fn keep_render(cache: &ImageCache, entity: &str, body: Bytes, face: Bytes) -> RenderOutcome {
    let (w1, w2) = tokio::join!(
        cache.put(entity, ImageKind::Body, ImageSource::Render, &body),
        cache.put(entity, ImageKind::Face, ImageSource::Render, &face)
    );
    if let Err(e) = w1.and(w2) {
        tracing::warn!(entity, error = %e, "a rendered profile image was not cached");
    }
    RenderOutcome::Rendered { body, face }
}

struct InflightGuard {
    inner: Arc<Inner>,
    entity: String,
    tx: broadcast::Sender<RenderOutcome>,
    outcome: Option<RenderOutcome>,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        {
            let mut map = self.inner.inflight.lock();
            map.remove(&self.entity);
        }
        let outcome = self
            .outcome
            .take()
            .unwrap_or_else(|| RenderOutcome::Failed("render task aborted".into()));
        let _ = self.tx.send(outcome);
    }
}

/// A work directory no other render uses. Unique per render: every pod runs
/// as process 1 and the in-flight guard is per process, so on a shared cache
/// directory two processes rendering one entity would otherwise share, and
/// delete, one directory.
fn workdir_for(root: &std::path::Path, entity: &str) -> std::path::PathBuf {
    root.join(format!("render-{entity}-{}", uuid::Uuid::new_v4().simple()))
}

/// Removes `render-*` work directories older than `max_age`, which a killed
/// render left behind (a random name is never reused, so nothing else would).
/// Age keeps a render still running in another process safe. Best effort.
fn sweep_stale_workdirs(root: &std::path::Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with("render-")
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A render the cache cannot keep (the collector holds the store lock) is still served.
    #[tokio::test]
    async fn a_render_the_cache_cannot_keep_is_still_served() {
        let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("render-keep-{}", uuid::Uuid::new_v4().simple()));
        let storage = Arc::new(crate::storage::Storage::from_config(&dir).await.unwrap());
        let cache = ImageCache::new(pool.clone(), storage, 60, None);
        let collector = crate::storage::gc::lock_store_exclusive(&pool)
            .await
            .unwrap();
        let outcome = keep_render(
            &cache,
            "entity",
            Bytes::from_static(b"body"),
            Bytes::from_static(b"face"),
        )
        .await;
        collector.rollback().await.unwrap();
        assert!(
            matches!(&outcome, RenderOutcome::Rendered { body, face } if body == "body" && face == "face"),
            "{outcome:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renders_of_one_entity_get_their_own_work_directories() {
        let root = std::path::Path::new("/cache/.render-tmp");
        assert_ne!(workdir_for(root, "bafy"), workdir_for(root, "bafy"));
    }

    #[test]
    fn a_stale_work_directory_is_swept_and_a_fresh_one_kept() {
        let root =
            std::env::temp_dir().join(format!("render-sweep-{}", uuid::Uuid::new_v4().simple()));
        let (old, fresh, other) = (
            root.join("render-a-1"),
            root.join("render-b-2"),
            root.join("keep"),
        );
        for dir in [&old, &fresh, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let aged = std::time::SystemTime::now() - 2 * STALE_WORKDIR_AGE;
        for dir in [&old, &other] {
            std::fs::File::open(dir)
                .unwrap()
                .set_modified(aged)
                .unwrap();
        }
        assert_eq!(sweep_stale_workdirs(&root, STALE_WORKDIR_AGE), 1);
        assert!(!old.exists() && fresh.exists() && other.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn miss_memo_remembers_recent_misses_only() {
        let memo = MissMemo::new(NOT_FOUND_TTL);
        assert!(!memo.hit("a"));
        memo.record("a");
        assert!(memo.hit("a"));
        assert!(!memo.hit("b"));
        memo.map
            .lock()
            .insert("old".into(), Instant::now() - NOT_FOUND_TTL * 2);
        assert!(!memo.hit("old"));
    }

    #[test]
    fn a_failed_render_is_not_repeated_within_the_ttl_and_is_after_it() {
        let memo = MissMemo::new(UNDRAWABLE_TTL);
        assert!(!memo.hit("broken"), "nothing failed yet: render");
        memo.record("broken");
        assert!(memo.hit("broken"), "within the TTL: do not render again");
        assert!(!memo.hit("fine"), "another avatar is unaffected");
        memo.map.lock().insert(
            "broken".into(),
            Instant::now() - UNDRAWABLE_TTL - Duration::from_secs(1),
        );
        assert!(!memo.hit("broken"), "after the TTL: render again");
    }

    #[test]
    fn the_failure_memo_stays_bounded() {
        let memo = MissMemo::new(UNDRAWABLE_TTL);
        for i in 0..NOT_FOUND_MAX + 10 {
            memo.record(&i.to_string());
        }
        assert_eq!(memo.map.lock().len(), NOT_FOUND_MAX);
        memo.map
            .lock()
            .insert("0".into(), Instant::now() - UNDRAWABLE_TTL * 2);
        memo.record("new");
        assert!(
            memo.hit("new") && !memo.hit("0"),
            "the expired entry makes room and is gone"
        );
    }
}
