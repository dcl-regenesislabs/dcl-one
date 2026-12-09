use super::*;
use common::sync::MutexExt;
use priority_gate::{DownloadAttempts, DownloadReaders, GateClosed, Registration};
use std::sync::Mutex;
use tokio::sync::oneshot;

pub(super) struct SharedDownload {
    readers: DownloadReaders,
    result: watch::Receiver<Option<Result<SharedBytes, AssetReaderError>>>,
}

pub(super) struct SharedReader {
    _registration: Registration,
    download: Arc<SharedDownload>,
}

impl SharedReader {
    pub(super) fn result(&self) -> watch::Receiver<Option<Result<SharedBytes, AssetReaderError>>> {
        self.download.result.clone()
    }
}

pub(super) type InFlightDownloads = Mutex<HashMap<String, Weak<SharedDownload>>>;

/// How a download is attempted: its headers and body-inactivity timeouts, and how many attempts
/// it may make.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FetchPolicy {
    pub(crate) headers_timeout: Duration,
    pub(crate) idle_timeout: Duration,
    pub(crate) max_attempts: u32,
    /// Read the body only this far, dropping the rest of the response.
    pub(crate) max_body: Option<usize>,
}

impl FetchPolicy {
    /// Content with no other source: a slow-but-progressing transfer is never killed, only a
    /// stall (no chunk for 10s) or a dead connection, and those are retried.
    pub(crate) const CONTENT: FetchPolicy = FetchPolicy {
        headers_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(10),
        max_attempts: MAX_ATTEMPTS,
        max_body: None,
    };
}

const MAX_ATTEMPTS: u32 = 4;

/// The wait before asking again after a failure that may pass a moment later: longer each time.
fn growing_wait(attempt: u32) -> Duration {
    Duration::from_millis(500 * u64::from(attempt))
}

/// `error` and every error under it, outermost first: a body that failed mid-transfer reads as
/// "error decoding response body" until its sources say whether the connection was reset, the
/// stream was refused or the bytes did not decode.
pub(crate) fn with_sources(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        let next = error.to_string();
        if !text.ends_with(&next) {
            text.push_str(": ");
            text.push_str(&next);
        }
        source = error.source();
    }
    text
}

/// Whether a failed send broke an established request rather than failing to connect: a
/// connection reset or a protocol error before the response, which a new connection may not
/// meet. A host that cannot be reached, a request that could not be built, and a closed gate
/// are answered at once. A browser's fetch does not say whether it reached the host, so on the
/// web a failed send is never one.
fn send_broke(error: &anyhow::Error) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    return error
        .downcast_ref::<reqwest::Error>()
        .is_some_and(|error| error.is_request() && !error.is_connect() && !error.is_timeout());
    #[cfg(target_arch = "wasm32")]
    {
        let _ = error;
        false
    }
}

impl IpfsIo {
    pub(super) fn share_download(
        self: &Arc<Self>,
        key: CacheKey,
        token: u16,
        path: PathBuf,
        remote: String,
        scene: Option<String>,
    ) -> (
        SharedReader,
        Option<impl ConditionalSendFuture<Output = ()> + 'static>,
    ) {
        // a far LOD the client named is a variant: one short attempt, the scene's own meshes
        // being the fallback
        let policy = if self.is_named_far_lod(&remote) {
            crate::bevy_variants::VARIANT_FETCH
        } else {
            FetchPolicy::CONTENT
        };
        self.share_download_with(key, token, path, remote, scene, policy)
    }

    /// [`Self::share_download`] under its own timeouts and attempts. Readers that join an
    /// in-flight download share the policy it was started with.
    pub(super) fn share_download_with(
        self: &Arc<Self>,
        key: CacheKey,
        token: u16,
        path: PathBuf,
        remote: String,
        scene: Option<String>,
        policy: FetchPolicy,
    ) -> (
        SharedReader,
        Option<impl ConditionalSendFuture<Output = ()> + 'static>,
    ) {
        let mut entries = self.in_flight.lock_ignore_poison();
        if let Some(download) = entries.get(&remote).and_then(Weak::upgrade) {
            if let Some(reader) = download.readers.try_register(scene.clone()) {
                debug!("[{token:?}]: remote url: `{remote}` joining in-flight download");
                return (
                    SharedReader {
                        _registration: reader,
                        download,
                    },
                    None,
                );
            }
        }
        entries.retain(|_, entry| entry.strong_count() > 0);
        let (cancel, cancelled) = oneshot::channel();
        let (reader, attempts) = DownloadReaders::first(
            &self.request_slots,
            scene,
            Some(cancel),
            self.preview_request_delay(),
        );
        let (sender, result) = watch::channel(None);
        let download = Arc::new(SharedDownload {
            readers: reader.readers.clone(),
            result,
        });
        let identity = Arc::downgrade(&download);
        entries.insert(remote.clone(), identity.clone());
        drop(entries);

        let io = self.clone();
        let task = async move {
            // The last registration cancels the transport, queue wait or backoff on both executors.
            let result = tokio::select! {
                biased;
                _ = cancelled => None,
                result = io.request_metrics.measure(io.clone().download_inner(
                    token, path, remote.clone(), Some(key), attempts, policy,
                )) => Some(result),
            };
            // Another reader may already have started a new generation for the same URL.
            let mut entries = io.in_flight.lock_ignore_poison();
            if entries
                .get(&remote)
                .is_some_and(|entry| entry.ptr_eq(&identity))
            {
                entries.remove(&remote);
            }
            drop(entries);
            if let Some(result) = result {
                sender.send_replace(Some(result));
            }
        };
        (
            SharedReader {
                _registration: reader,
                download,
            },
            Some(task),
        )
    }

    pub(super) async fn download(
        self: Arc<Self>,
        token: u16,
        path: PathBuf,
        remote: String,
        cache_key: Option<CacheKey>,
        scene: Option<String>,
    ) -> Result<SharedBytes, AssetReaderError> {
        let (_reader, attempts) = DownloadReaders::first(
            &self.request_slots,
            scene,
            None,
            self.preview_request_delay(),
        );
        self.request_metrics
            .measure(self.clone().download_inner(
                token,
                path,
                remote,
                cache_key,
                attempts,
                FetchPolicy::CONTENT,
            ))
            .await
    }

    /// The first `len` bytes of `remote`, through the request slots of `scene`'s queue: asked for
    /// as a range, read no further when a host sends the whole body, and never cached.
    pub(super) async fn fetch_prefix(
        self: Arc<Self>,
        remote: &str,
        len: usize,
        scene: Option<String>,
    ) -> Result<Vec<u8>, AssetReaderError> {
        let (_reader, attempts) = DownloadReaders::first(
            &self.request_slots,
            scene,
            None,
            self.preview_request_delay(),
        );
        let request = self
            .client
            .get(remote)
            .header(reqwest::header::RANGE, format!("bytes=0-{}", len - 1))
            .build()
            .map_err(|e| AssetReaderError::Io(Arc::new(std::io::Error::other(e))))?;
        let policy = FetchPolicy {
            max_body: Some(len),
            ..FetchPolicy::CONTENT
        };
        let fetched = self
            .request_metrics
            .measure(self.fetch_request_inner(
                attempts,
                request,
                &self.client,
                policy,
                None,
                async_std::task::sleep,
            ))
            .await
            .map_err(|e| {
                let detail = match e {
                    platform::FetchError::Headers => "timed out awaiting headers".to_owned(),
                    platform::FetchError::Stalled => "stalled".to_owned(),
                    platform::FetchError::Send(e) => format!("server responded `{e}`"),
                    platform::FetchError::Status(s, _) => {
                        format!("server responded with status {s}")
                    }
                    platform::FetchError::Body(e) => format!("body stream error: {e}"),
                };
                AssetReaderError::Io(Arc::new(std::io::Error::other(
                    self.private
                        .redact(remote, format!("first bytes of `{remote}`: {detail}")),
                )))
            })?;
        Ok(fetched.body)
    }

    /// Fetch unsigned content through its owner's gate queue, or the unowned queue.
    pub async fn fetch_request(
        &self,
        request: reqwest::Request,
        client: reqwest::Client,
        headers_timeout: Duration,
        idle_timeout: Duration,
        owner: Option<String>,
    ) -> Result<platform::FetchedResponse, platform::FetchError<anyhow::Error>> {
        let (_reader, attempts) = DownloadReaders::first(
            &self.request_slots,
            owner,
            None,
            self.preview_request_delay(),
        );
        self.request_metrics
            .measure(self.fetch_request_inner(
                attempts,
                request,
                &client,
                FetchPolicy {
                    headers_timeout,
                    idle_timeout,
                    max_attempts: MAX_ATTEMPTS,
                    max_body: None,
                },
                None,
                async_std::task::sleep,
            ))
            .await
    }

    /// [`Self::fetch_request`] in a single attempt: for a request with a fallback of its own,
    /// where a retry would only hold a request slot the fallback could use.
    pub(crate) async fn fetch_request_once(
        &self,
        request: reqwest::Request,
        client: reqwest::Client,
        headers_timeout: Duration,
        idle_timeout: Duration,
        owner: Option<String>,
    ) -> Result<platform::FetchedResponse, platform::FetchError<anyhow::Error>> {
        let (_reader, attempts) = DownloadReaders::first(
            &self.request_slots,
            owner,
            None,
            self.preview_request_delay(),
        );
        self.request_metrics
            .measure(self.fetch_request_inner(
                attempts,
                request,
                &client,
                FetchPolicy {
                    headers_timeout,
                    idle_timeout,
                    max_attempts: 1,
                    max_body: None,
                },
                None,
                async_std::task::sleep,
            ))
            .await
    }

    /// A retry competes with every other waiting download, even for an immediate timeout retry.
    async fn fetch_request_inner<F: std::future::Future<Output = ()>>(
        &self,
        mut attempts: DownloadAttempts,
        request: reqwest::Request,
        client: &reqwest::Client,
        policy: FetchPolicy,
        mut timing: Option<&mut DownloadTiming>,
        retry_wait: impl Fn(Duration) -> F,
    ) -> Result<platform::FetchedResponse, platform::FetchError<anyhow::Error>> {
        let is_get = request.method() == reqwest::Method::GET;
        let max = policy.max_attempts.max(1);
        let mut original = Some(request);
        for attempt in 1..=max {
            // Keep a replayable GET for the next attempt. Consume every other request once.
            let request = original
                .as_ref()
                .filter(|_| is_get && attempt < max)
                .and_then(reqwest::Request::try_clone)
                .or_else(|| original.take())
                .expect("request is replayable or this is its only attempt");
            let permit = attempts
                .acquire()
                .await
                .map_err(|e| platform::FetchError::Send(anyhow!(e)))?;
            let mut observe = timing.as_deref_mut().map(DownloadTiming::begin_attempt);
            let send = |request: reqwest::Request| {
                add_saturating(&self.request_metrics.attempts, 1);
                if attempt > 1 {
                    add_saturating(&self.request_metrics.retries, 1);
                }
                async { client.execute(request).await.map_err(anyhow::Error::from) }
            };
            let on_chunk = |bytes| {
                add_saturating(&self.request_metrics.bytes, bytes as u64);
                if let Some(observe) = &mut observe {
                    observe(bytes);
                }
            };
            let result = match policy.max_body {
                Some(max_body) => {
                    platform::http::fetch_prefix_with_permit(
                        permit,
                        request,
                        send,
                        policy.headers_timeout,
                        policy.idle_timeout,
                        max_body,
                        on_chunk,
                    )
                    .await
                }
                None => {
                    platform::http::fetch_with_permit(
                        permit,
                        request,
                        send,
                        policy.headers_timeout,
                        policy.idle_timeout,
                        on_chunk,
                    )
                    .await
                }
            };
            let retry = match &result {
                Err(platform::FetchError::Status(status, headers)) => {
                    add_saturating(&self.request_metrics.status_failures, 1);
                    server_retry_delay(*status, headers)
                        .filter(|delay| *delay <= platform::http::MAX_RETRY_AFTER)
                        // A host that is briefly unavailable (a gateway error, a CDN that lost its
                        // origin, or GitHub Pages' 503 under load) answers the same request a
                        // moment later and says nothing usable about when: wait a little longer
                        // each time, then ask.
                        .or_else(|| {
                            matches!(status.as_u16(), 502..=504 | 520..=524)
                                .then(|| growing_wait(attempt))
                        })
                }
                // A connection that broke mid-request (reset, refused stream, protocol error)
                // fails every download on it at once; a moment later a new one serves them.
                Err(platform::FetchError::Body(_)) => Some(growing_wait(attempt)),
                Err(platform::FetchError::Send(e)) if send_broke(e) => Some(growing_wait(attempt)),
                Err(platform::FetchError::Headers | platform::FetchError::Stalled) => {
                    Some(Duration::ZERO)
                }
                Err(platform::FetchError::Send(e))
                    if e.downcast_ref::<reqwest::Error>()
                        .is_some_and(reqwest::Error::is_timeout) =>
                {
                    Some(Duration::ZERO)
                }
                _ => None,
            };
            if let (Some(request), Some(delay)) = (&original, retry) {
                let url = request.url().as_str();
                let message = match &result {
                    Err(platform::FetchError::Status(status, _)) => format!(
                        "content request to `{url}` returned {status}, retrying in {delay:?} (attempt {attempt}/{max})"
                    ),
                    Err(platform::FetchError::Stalled) => format!(
                        "body from `{url}` stalled, retrying in {delay:?} (attempt {attempt}/{max})"
                    ),
                    Err(platform::FetchError::Body(e)) => format!(
                        "body from `{url}` failed: {}; retrying in {delay:?} (attempt {attempt}/{max})",
                        with_sources(e)
                    ),
                    Err(platform::FetchError::Send(e)) if send_broke(e) => format!(
                        "request to `{url}` broke: {e:#}; retrying in {delay:?} (attempt {attempt}/{max})"
                    ),
                    _ => format!("request to `{url}` timed out, retrying in {delay:?} (attempt {attempt}/{max})"),
                };
                warn!("{}", self.private.redact(url, message));
                if !delay.is_zero() {
                    retry_wait(delay).await;
                }
                continue;
            }
            return result;
        }
        unreachable!()
    }

    async fn download_inner(
        self: Arc<Self>,
        token: u16,
        path: PathBuf,
        remote: String,
        cache_key: Option<CacheKey>,
        attempts: DownloadAttempts,
        policy: FetchPolicy,
    ) -> Result<SharedBytes, AssetReaderError> {
        let start = web_time::Instant::now();
        let ipfs_io_read_state = IpfsIoReadState {
            #[cfg(feature = "ipfs_debug")]
            sender: &self.debug_overlay_sender,
            path: Cow::Owned(path),
            #[cfg(feature = "ipfs_debug")]
            start,
        };

        let private = self.private.is_private(&remote);
        debug!(
            "[{token:?}]: remote url: `{}` awaiting a request slot",
            self.display_url(&remote)
        );
        // a request slot, granted nearest scene first
        let _deferred_in_flight = DeferredDropper::new(&IPFS_IN_FLIGHT);
        let mut no_cache = false;
        let client = &self.client;
        let request = client.get(&remote);
        #[cfg(target_arch = "wasm32")]
        let request = if skips_browser_cache(cache_key.as_ref()) {
            request.fetch_cache_reload()
        } else {
            request
        };

        let request = ipfs_io_read_state.send_failure(request.build().map_err(|e| {
            AssetReaderError::Io(Arc::new(std::io::Error::other(format!("[{token:?}]: {e}"))))
        }))?;

        // Headers-phase timeout + body inactivity timeout; the total transfer
        // time is unbounded, so a slow-but-progressing download is never
        // killed — only a stall or a dead connection trips.
        let mut timing = DownloadTiming::default();
        let fetched = match self
            .fetch_request_inner(
                attempts,
                request,
                client,
                policy,
                Some(&mut timing),
                async_std::task::sleep,
            )
            .await
        {
            Ok(fetched) => fetched,
            Err(e) => {
                if matches!(&e, platform::FetchError::Send(e) if e.is::<GateClosed>()) {
                    return Err(AssetReaderError::Io(Arc::new(std::io::Error::new(
                        ErrorKind::Interrupted,
                        GateClosed,
                    ))));
                }
                #[cfg(not(target_arch = "wasm32"))]
                if matches!(&e, platform::FetchError::Send(e) if e.downcast_ref::<reqwest::Error>().is_some_and(reqwest::Error::is_connect))
                {
                    self.request_metrics
                        .downloads
                        .lock_ignore_poison()
                        .connect_failed += 1;
                }
                self.far_lod_fetched(
                    &remote,
                    Err(match &e {
                        platform::FetchError::Status(status, _) => Some(*status),
                        _ => None,
                    }),
                );
                self.private.record(
                    &remote,
                    Some(match &e {
                        platform::FetchError::Status(status, _) => status.as_u16(),
                        _ => 0,
                    }),
                );
                // a catalyst only activates an entity once it holds all of its files, so a server
                // that says a content hash's url is wrong says so for the rest of the session;
                // preview always asks again
                let session = match (&e, &cache_key) {
                    (platform::FetchError::Status(status, _), Some(CacheKey::Content(_)))
                        if !self.is_preview && failed_remotes::is_definitive(*status) =>
                    {
                        Some(*status)
                    }
                    _ => None,
                };
                // a definitive status is the server's answer about the url; any other failure
                // may pass when the file is asked for again
                let may_pass = !matches!(&e, platform::FetchError::Status(status, _)
                    if failed_remotes::is_definitive(*status));
                let detail = match e {
                    platform::FetchError::Headers => "timed out awaiting headers".to_owned(),
                    platform::FetchError::Stalled => {
                        format!("stalled (no data for {}s)", policy.idle_timeout.as_secs())
                    }
                    platform::FetchError::Send(e) => format!("server responded `{e:#}`"),
                    platform::FetchError::Status(s, _) => {
                        format!("server responded with status {s}")
                    }
                    platform::FetchError::Body(e) => {
                        format!("body stream error: {}", with_sources(&e))
                    }
                };
                if !private {
                    self.failed_remotes.lock_ignore_poison().record_failure(
                        remote.clone(),
                        session,
                        may_pass,
                        Instant::now(),
                    );
                }
                return ipfs_io_read_state.send_failure(Err(DownloadFailed::reader_error(
                    self.private.redact(
                        &remote,
                        format!("[{token:?}] failed to retrieve `{remote}`: {detail}"),
                    ),
                    may_pass,
                )));
            }
        };

        if let Some(cache_control) = fetched.headers.get("cache-control") {
            if cache_control
                .to_str()
                .unwrap_or_default()
                .contains("no-store")
            {
                no_cache = true;
            }
        }

        if let Some(start) = timing.started {
            self.request_metrics
                .downloads
                .lock_ignore_poison()
                .download(fetched.body.len(), start.elapsed(), timing.first_byte);
        }
        let data = SharedBytes(Arc::new(fetched.body));

        // The starting read's key determines the check for every reader sharing the download.
        // A cached content hash answers for every server, so only verified bytes belong under it.
        let verified = match &cache_key {
            Some(CacheKey::Content(hash)) => match content_hash::check_content_hash(hash, &data) {
                content_hash::Check::Matches => true,
                content_hash::Check::Differs => {
                    let message = format!(
                        "[{token:?}] `{remote}` ({} bytes) does not hash to `{hash}`",
                        data.len()
                    );
                    warn!("{message}");
                    // asked for again after the retry window, as bytes changed on the way would
                    // be; but a body read to its end with other bytes mostly comes from a stored
                    // file that is broken or chunked another way, which asking again does not
                    // change
                    self.failed_remotes.lock_ignore_poison().record_failure(
                        remote.clone(),
                        None,
                        false,
                        Instant::now(),
                    );
                    return ipfs_io_read_state
                        .send_failure(Err(DownloadFailed::reader_error(message, false)));
                }
                content_hash::Check::Unknown => {
                    warn!("`{remote}` is named `{hash}`, which is not a content hash this client checks: not caching it");
                    false
                }
            },
            _ => true,
        };

        // fill the web cache, which callers read before they download: content under its hash,
        // for every server, once checked; a url under its own key
        #[cfg(target_arch = "wasm32")]
        {
            let kept = match &cache_key {
                Some(CacheKey::Content(hash)) if verified => {
                    web_cache::share(&remote, hash, &data).await
                }
                Some(CacheKey::Url(_)) if !no_cache => web_cache::keep(&remote, &data).await,
                _ => Ok(()),
            };
            if let Err(e) = kept {
                warn!("failed to cache `{remote}`: {e:?}");
            }
        }

        #[cfg(not(target_arch = "wasm32"))]
        if let Some(key) = cache_key
            .as_ref()
            .filter(|_| !no_cache && self.cache_path().is_some())
        {
            if verified {
                if let Err(error) = self.cache_bytes(key.name(), &data).await {
                    warn!("failed to cache `{remote}`: {error}");
                }
            }
        }

        debug!(
            "[{token:?}]: completed remote url: `{}`",
            self.display_url(&remote)
        );
        self.far_lod_fetched(&remote, Ok(()));
        self.private.record(&remote, None);
        self.failed_remotes.lock_ignore_poison().forget(&remote);
        ipfs_io_read_state.send_success(data.len());
        Ok(data)
    }

    /// Atomically publish bytes under a native cache key. Each writer owns its staging file.
    pub async fn cache_bytes(&self, key: &str, data: &[u8]) -> anyhow::Result<()> {
        let Some(root) = self.cache_path() else {
            return Ok(());
        };
        let Some(destination) = root.join_relative(key) else {
            anyhow::bail!("refusing to cache under `{key}`");
        };
        let pid = std::process::id();
        let (path, file) = loop {
            let sequence = self.next_cache_part.fetch_add(1, Ordering::Relaxed);
            let Some(path) = root.join_relative(format!("{key}.part-{pid}-{sequence}")) else {
                anyhow::bail!("refusing to cache under `{key}`");
            };
            match async_fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .await
            {
                Ok(file) => break (path, file),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let mut staging = CacheTemp {
            path,
            published: false,
        };
        // On cancellation the file handle must close before the guard removes the staging file.
        let mut file = file;
        file.write_all(data).await?;
        file.sync_all().await?;
        drop(file);
        async_fs::rename(&staging.path, destination).await?;
        staging.published = true;
        Ok(())
    }
}

struct CacheTemp {
    path: PathBuf,
    published: bool,
}

// R14 exception: removes the staging file `cache_bytes` created. A cancelled caller is dropped
// mid-await, so this is the only code of it that still runs, on the caller's own task.
impl Drop for CacheTemp {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[derive(Default)]
pub(super) struct RequestMetrics {
    pub(super) downloads: Mutex<request_metrics::DownloadStats>,
    pub(super) attempts: AtomicU64,
    pub(super) bytes: AtomicU64,
    pub(super) duration_ms: AtomicU64,
    pub(super) retries: AtomicU64,
    pub(super) status_failures: AtomicU64,
    pub(super) cancelled: AtomicU64,
}

fn add_saturating(counter: &AtomicU64, value: u64) {
    counter.update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        old.saturating_add(value)
    });
}

/// The transfer starts at the first grant. First-byte latency belongs to the successful attempt.
#[derive(Default)]
struct DownloadTiming {
    started: Option<Instant>,
    first_byte: Option<Duration>,
}

impl DownloadTiming {
    fn begin_attempt(&mut self) -> impl FnMut(usize) + '_ {
        let now = Instant::now();
        self.started.get_or_insert(now);
        self.first_byte = None;
        move |bytes| {
            if bytes > 0 && self.first_byte.is_none() {
                self.first_byte = Some(now.elapsed());
            }
        }
    }
}

struct RequestMeasurement<'a> {
    metrics: &'a RequestMetrics,
    started: Instant,
    completed: bool,
}
impl Drop for RequestMeasurement<'_> {
    fn drop(&mut self) {
        add_saturating(
            &self.metrics.duration_ms,
            self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
        );
        if !self.completed {
            add_saturating(&self.metrics.cancelled, 1);
        }
    }
}

impl RequestMetrics {
    pub(super) fn counters(&self) -> [(DiagnosticPath, &AtomicU64); 6] {
        [
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_ATTEMPTS") },
                &self.attempts,
            ),
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_BYTES") },
                &self.bytes,
            ),
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_DURATION_MS") },
                &self.duration_ms,
            ),
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_RETRIES") },
                &self.retries,
            ),
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_STATUS_FAILURES") },
                &self.status_failures,
            ),
            (
                const { DiagnosticPath::const_new("IPFS_REQUEST_CANCELLED") },
                &self.cancelled,
            ),
        ]
    }

    pub(super) async fn measure<T>(&self, operation: impl std::future::Future<Output = T>) -> T {
        let mut measurement = RequestMeasurement {
            metrics: self,
            started: Instant::now(),
            completed: false,
        };
        let result = operation.await;
        measurement.completed = true;
        result
    }
}

/// A stopgap for a defect of the profile image host, to remove once that host is fixed
/// (decentraland/dcl-one#3483): whether the browser's own cache is left out of a download (the
/// request is sent with the `reload` cache mode).
///
/// `profile-images.decentraland.org` redirects a face to a bucket that sends its CORS headers
/// only to a request with an `Origin`, and `Vary: Origin` on no other answer. The page shows the
/// player's own face in an `<img>`, a request without an `Origin`, so the browser holds a copy
/// without the headers and answers the engine's request with it: that request fails. The browser
/// is right to reuse the copy; the server owes the `Vary`.
///
/// Only a url download is sent this way. One named by a content hash, and one with no cache key
/// (preview content, an inline entity's files), keep the browser's cache.
#[cfg(any(target_arch = "wasm32", test))]
fn skips_browser_cache(cache_key: Option<&CacheKey>) -> bool {
    matches!(cache_key, Some(CacheKey::Url(_)))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "download_tests.rs"]
mod tests;
