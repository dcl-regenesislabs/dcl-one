//! The sync sources, the peers this node takes profiles from (sync's: the DAO
//! catalyst list when it reads one, else `SYNC_SOURCE`; the read-through's:
//! `SYNC_SOURCE`), asked whether they hold a profile by a worker with an origin
//! (`PROFILE_IMAGES_ORIGIN_URL`). A profile a source holds came from the
//! network the origin draws for, so the worker leaves its pictures to the
//! origin, which `/profile-images` asks before anything is drawn here; it
//! draws only the profiles deployed here, which no source holds. A profile the
//! origin has not drawn has no picture here until it does.
//!
//! A source holds an entity when `GET {source}/contents/{entity}` answers 2xx
//! with its entity file: a body whose hash is not the entity id, as from a
//! host that answers 200 for any path, is no answer. The body is hashed as it
//! arrives, up to the content server's entity file limit. Sources are read as
//! sync downloads a file: with the sync client, which trusts the `SYNC_SOURCE`
//! hosts, following at most two checked redirects. All are asked at once, and
//! the first that holds it settles it, so a question takes at most one
//! request's limit. When none holds it, one 404 is enough to draw it here: a
//! source that answers anything else, or not at all, does not hold back the
//! profiles deployed here while another answers: the others get [`GRACE`]
//! after that 404 to start a 2xx, and one that has started it finishes
//! within its own limit. With no source answering, the question stays open.
//!
//! An entity a source holds stays held, so it is remembered while the
//! sources stay the same: a reader's request that reopens a job left to the
//! origin asks no source again.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use futures::StreamExt;
use futures::stream::FuturesUnordered;
use parking_lot::{Mutex, RwLock};

use crate::auth::{HashV0Writer, HashV1Writer, is_canonical_cid};
use crate::content::partial_deployments::MAX_ENTITY_FILE_SIZE_BYTES;
use crate::http::{
    CheckedRedirectClient, SendError, get_following_checked_redirects, read_body_capped,
};

/// One request's limit, its body included.
const TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(1000)
} else {
    Duration::from_secs(10)
};

/// The most of an answer other than an entity file read, whole so its
/// connection serves the next request.
const BODY_MAX: usize = 64 * 1024;

/// Redirects followed per request, as sync's file downloads follow them.
const MAX_REDIRECTS: usize = 2;

/// How long the other sources may still start a 2xx once one answered 404.
const GRACE: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(2)
};

/// How many held entities are remembered (each about a hundred bytes); the
/// oldest is forgotten first.
const REMEMBERED: usize = 50_000;

/// A handle: its clones share the sources, so a refresh reaches the worker,
/// and what they found held.
#[derive(Clone)]
pub struct Peers {
    http: CheckedRedirectClient,
    sources: Arc<RwLock<Vec<String>>>,
    held: Arc<Mutex<Held>>,
}

#[derive(Default)]
struct Held {
    entities: HashSet<String>,
    order: VecDeque<String>,
    /// Bumped by each change of sources, so an answer from the old set is
    /// not remembered under the new one.
    generation: u64,
}

impl Held {
    fn remember(&mut self, entity: &str) {
        if self.entities.insert(entity.to_string()) {
            self.order.push_back(entity.to_string());
            if self.order.len() > REMEMBERED
                && let Some(oldest) = self.order.pop_front()
            {
                self.entities.remove(&oldest);
            }
        }
    }
}

impl Peers {
    /// `http`: the sync client (`content::sync::sync_http_client`). `sources`:
    /// peer content URLs, as `parse_sync_sources` returns them.
    pub fn new(http: CheckedRedirectClient, sources: Vec<String>) -> Self {
        let peers = Self {
            http,
            sources: Arc::default(),
            held: Arc::default(),
        };
        peers.set_sources(sources);
        peers
    }

    pub fn sources(&self) -> Vec<String> {
        self.sources.read().clone()
    }

    /// Replaces the sources, without a trailing `/` and without repeats
    /// (compared case-insensitively). A different set forgets what the old
    /// one held: a source taken out no longer holds anything back.
    pub fn set_sources(&self, sources: Vec<String>) {
        let mut seen = HashSet::new();
        let sources: Vec<String> = sources
            .into_iter()
            .map(|source| source.trim_end_matches('/').to_string())
            .filter(|source| seen.insert(source.to_ascii_lowercase()))
            .collect();
        let mut current = self.sources.write();
        let was: HashSet<String> = current.iter().map(|s| s.to_ascii_lowercase()).collect();
        if was != seen {
            let mut held = self.held.lock();
            *held = Held {
                generation: held.generation + 1,
                ..Held::default()
            };
        }
        *current = sources;
    }

    /// Whether a source holds `entity`, a deployment's id. `Err` names a
    /// source that could not answer, when no source answered at all.
    pub async fn hold(&self, entity: &str) -> Result<bool, String> {
        // No peer holds what is not an entity id, and it goes into a URL.
        if !is_canonical_cid(entity) {
            return Ok(false);
        }
        let generation = {
            let held = self.held.lock();
            if held.entities.contains(entity) {
                return Ok(true);
            }
            held.generation
        };
        let sources = self.sources();
        // Sources sending a 2xx body, which the grace does not cut.
        let reading = AtomicUsize::new(0);
        let reading = &reading;
        let mut answers: FuturesUnordered<_> = sources
            .iter()
            .map(|source| async move {
                let url = format!("{source}/contents/{entity}");
                let got = tokio::time::timeout(TIMEOUT, async {
                    let resp =
                        get_following_checked_redirects(&self.http, &url, MAX_REDIRECTS).await?;
                    let status = resp.status();
                    if status.is_success() {
                        let _reading = Reading::start(reading);
                        return Ok((status, is_file_of(resp, entity).await));
                    }
                    // Read so the connection serves the next request.
                    let _ = read_body_capped(resp, BODY_MAX).await;
                    Ok::<_, SendError>((status, false))
                })
                .await;
                (source, got)
            })
            .collect();
        let mut missing = false;
        let mut unanswered = None;
        // Set by the first 404: the others start a 2xx by then or not at all.
        let mut settle = None;
        loop {
            let next = match settle {
                Some(deadline) => match tokio::time::timeout_at(deadline, answers.next()).await {
                    Ok(next) => next,
                    Err(_) if reading.load(Ordering::SeqCst) > 0 => answers.next().await,
                    Err(_) => break,
                },
                None => answers.next().await,
            };
            let Some((source, got)) = next else {
                break;
            };
            match got {
                Ok(Ok((_, true))) => {
                    let mut held = self.held.lock();
                    if held.generation == generation {
                        held.remember(entity);
                    }
                    return Ok(true);
                }
                Ok(Ok((status, false))) if status.is_success() => {
                    unanswered = Some(format!(
                        "{source} answered {status} without {entity}'s file"
                    ))
                }
                Ok(Ok((reqwest::StatusCode::NOT_FOUND, _))) => {
                    missing = true;
                    settle.get_or_insert_with(|| tokio::time::Instant::now() + GRACE);
                }
                Ok(Ok((status, _))) => unanswered = Some(format!("{source} answered {status}")),
                Ok(Err(e)) => unanswered = Some(format!("{source}: {e}")),
                Err(_) => {
                    unanswered = Some(format!("{source}: no answer in {} ms", TIMEOUT.as_millis()))
                }
            }
        }
        match unanswered {
            Some(error) if !missing => Err(error),
            _ => Ok(false),
        }
    }
}

/// Counts a source sending a 2xx body while it lives, however it ends.
struct Reading<'a>(&'a AtomicUsize);

impl<'a> Reading<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether the body of `resp` is `entity`'s file, hashed as it arrives: its
/// CIDv0 (`Qm`) or CIDv1 (`ba`) is `entity`, within the entity file limit.
async fn is_file_of(mut resp: reqwest::Response, entity: &str) -> bool {
    enum Hasher {
        V0(HashV0Writer),
        V1(HashV1Writer),
    }
    let mut hasher = match entity {
        e if !is_canonical_cid(e) => return false,
        e if e.starts_with("Qm") => Hasher::V0(HashV0Writer::new()),
        e if e.starts_with("ba") => Hasher::V1(HashV1Writer::new()),
        _ => return false,
    };
    let mut read = 0;
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                read += chunk.len();
                if read > MAX_ENTITY_FILE_SIZE_BYTES {
                    return false;
                }
                match &mut hasher {
                    Hasher::V0(h) => h.update(&chunk),
                    Hasher::V1(h) => h.update(&chunk),
                }
            }
            Ok(None) => break,
            Err(_) => return false,
        }
    }
    let hash = match hasher {
        Hasher::V0(h) => h.finish(),
        Hasher::V1(h) => h.finish(),
    };
    hash == entity
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source on loopback that takes connections and never answers.
    async fn silent() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        format!("http://{addr}/content")
    }

    /// A source on loopback that holds nothing.
    async fn empty() -> String {
        empty_after(Duration::ZERO).await
    }

    /// A source on loopback that holds nothing and says so after `delay`.
    async fn empty_after(delay: Duration) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(move || async move {
            tokio::time::sleep(delay).await;
            axum::http::StatusCode::NOT_FOUND
        });
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/content")
    }

    fn peers(sources: Vec<String>) -> Peers {
        let http = crate::content::sync::sources_http_client(&sources).unwrap();
        Peers::new(http, sources)
    }

    #[test]
    fn each_source_is_asked_once() {
        let http = crate::content::sync::sources_http_client(&[]).unwrap();
        let peers = Peers::new(http, vec!["https://a.example/content/".into()]);
        peers.set_sources(vec![
            "https://b.example/content".into(),
            "https://A.example/content".into(),
            "https://a.example/content/".into(),
        ]);
        assert_eq!(
            peers.sources(),
            ["https://b.example/content", "https://A.example/content"]
        );
    }

    #[tokio::test]
    async fn a_source_that_does_not_answer_holds_nothing_back_while_another_does() {
        let (silent, empty) = (silent().await, empty().await);
        let entity = crate::auth::hash_bytes_v1(b"{\"type\":\"profile\"}");
        let alone = peers(vec![silent.clone()]).hold(&entity).await;
        assert!(alone.unwrap_err().contains("no answer in 1000 ms"));
        // Settled by the 404 and its grace, not by the silent source's limit.
        let both = peers(vec![silent, empty]);
        let started = std::time::Instant::now();
        assert_eq!(both.hold(&entity).await, Ok(false));
        assert!(started.elapsed() < TIMEOUT, "{:?}", started.elapsed());
    }

    /// A source on loopback that holds `files` (entity id to file) and counts
    /// the requests for them.
    /// Each answer's headers go out at once and its file after `delay`.
    async fn holding(
        files: Vec<(String, Vec<u8>)>,
        delay: Duration,
    ) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use axum::extract::Path;
        use axum::response::IntoResponse;
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let files: std::collections::HashMap<_, _> = files.into_iter().collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/content/contents/{entity}",
            axum::routing::get(move |Path(entity): Path<String>| {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let resp = match files.get(&entity) {
                    Some(file) => {
                        let file = file.clone();
                        axum::body::Body::from_stream(futures::stream::once(async move {
                            tokio::time::sleep(delay).await;
                            Ok::<_, std::io::Error>(file)
                        }))
                        .into_response()
                    }
                    None => axum::http::StatusCode::NOT_FOUND.into_response(),
                };
                async move { resp }
            }),
        );
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/content"), asked)
    }

    #[tokio::test]
    async fn a_held_entity_file_of_any_kind_or_size_is_held_and_asked_for_once() {
        // Past the 64 KiB cap for other answers and past one 256 KiB CIDv1
        // chunk; and a CIDv0 (`Qm`) entity.
        let large = vec![b'x'; 300 * 1024];
        let old = b"{\"type\":\"profile\"}".to_vec();
        let (large_id, old_id) = (
            crate::auth::hash_bytes_v1(&large),
            crate::auth::hash_bytes(&old),
        );
        let (source, asked) = holding(
            vec![(large_id.clone(), large), (old_id.clone(), old)],
            Duration::ZERO,
        )
        .await;
        let peers = peers(vec![source.clone()]);
        assert_eq!(peers.hold(&large_id).await, Ok(true));
        assert_eq!(peers.hold(&old_id).await, Ok(true));
        assert_eq!(peers.hold("../not-an-entity").await, Ok(false));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
        // Remembered: a reader's reopened job asks no source again.
        assert_eq!(peers.hold(&large_id).await, Ok(true));
        assert_eq!(peers.clone().hold(&old_id).await, Ok(true));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
        // The same sources keep it; a different set asks again.
        peers.set_sources(vec![format!("{}/", source.to_uppercase())]);
        assert_eq!(peers.hold(&large_id).await, Ok(true));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
        peers.set_sources(vec![source.clone(), empty().await]);
        assert_eq!(peers.hold(&large_id).await, Ok(true));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_source_already_sending_the_file_is_waited_for_past_the_grace() {
        let file = b"{\"type\":\"profile\",\"slow\":true}".to_vec();
        let id = crate::auth::hash_bytes_v1(&file);
        let (slow, asked) = holding(vec![(id.clone(), file)], GRACE * 2).await;
        // The 404 comes after the holder's headers, so the order is fixed.
        let peers = peers(vec![slow.clone(), empty_after(GRACE / 2).await]);
        assert_eq!(peers.hold(&id).await, Ok(true));
        assert_eq!(asked.load(Ordering::SeqCst), 1);

        // Sources changed while it is asked: its answer stands, but is not
        // remembered under the new set.
        peers.set_sources(vec![slow.clone()]);
        let asking = tokio::spawn({
            let (peers, id) = (peers.clone(), id.clone());
            async move { peers.hold(&id).await }
        });
        tokio::time::sleep(GRACE / 2).await;
        peers.set_sources(vec![slow, empty_after(GRACE / 2).await]);
        assert_eq!(asking.await.unwrap(), Ok(true));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        assert_eq!(peers.hold(&id).await, Ok(true));
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }
}
