use super::*;
use crate::{
    failed_remotes::Repeat, ipfs_path::IpfsType, ContentMap, EndpointConfig, IpfsEntity,
    RealmConfig, ServerAbout,
};
use common::sync::MutexExt;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Notify,
    time::timeout,
};

const LIMIT: Duration = Duration::from_secs(10);
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx";
const BUSY: &[u8] = b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
const UNAVAILABLE: &[u8] =
    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
/// A body that stops before the length its headers promise.
const CUT: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nxx";

struct Server(TcpListener);

impl Server {
    async fn start() -> Self {
        Self(TcpListener::bind("127.0.0.1:0").await.unwrap())
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}/{path}", self.0.local_addr().unwrap())
    }

    async fn next(&self, path: &str) -> TcpStream {
        let (socket, _) = self.0.accept().await.unwrap();
        let mut request = BufReader::new(socket);
        let mut line = String::new();
        request.read_line(&mut line).await.unwrap();
        assert_eq!(
            line.split_whitespace().nth(1),
            Some(format!("/{path}").as_str())
        );
        loop {
            line.clear();
            assert!(request.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
        }
        request.into_inner()
    }

    async fn reply(&self, path: &str, response: &[u8]) {
        self.next(path).await.write_all(response).await.unwrap();
    }
}

fn ipfs() -> Arc<IpfsIo> {
    IoTaskPool::get_or_init(bevy::tasks::TaskPool::new);
    Arc::new(IpfsIo::new(
        false,
        Box::new(FileAssetReader::new("assets")),
        None,
        Default::default(),
        1,
        #[cfg(feature = "ipfs_debug")]
        tokio::sync::mpsc::unbounded_channel().0,
    ))
}

fn asset(
    io: &Arc<IpfsIo>,
    server: &Server,
    path: &str,
    owner: Option<&str>,
) -> tokio::task::JoinHandle<Result<SharedBytes, AssetReaderError>> {
    tokio::spawn(io.clone().download(
        1,
        path.into(),
        server.url(path),
        None,
        owner.map(str::to_owned),
    ))
}

fn shared(io: &Arc<IpfsIo>, server: &Server, path: &str, owner: &str) -> SharedReader {
    let (reader, task) = io.share_download(
        CacheKey::Url(path.to_owned()),
        1,
        path.into(),
        server.url(path),
        Some(owner.to_owned()),
    );
    if let Some(task) = task {
        IoTaskPool::get().spawn_compat(task).detach();
    }
    reader
}

async fn until(condition: impl Fn() -> bool) {
    while !condition() {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn retry_uses_live_priorities_after_another_download_completes_in_backoff() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        io.register_download_priority("retry", LoadPriority::TOP);
        io.register_download_priority("competitor", LoadPriority::SCENE_PENDING);
        io.register_download_priority("first-reader", LoadPriority::TOP);
        let (first_reader, attempts) = DownloadReaders::first(
            &io.request_slots,
            Some("first-reader".to_owned()),
            None,
            None,
        );
        let owners = first_reader.readers.clone();
        let sleeping = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let retry = {
            let io = io.clone();
            let sleeping = sleeping.clone();
            let resume = resume.clone();
            let request = io.client.get(server.url("retry")).build().unwrap();
            tokio::spawn(async move {
                io.fetch_request_inner(
                    attempts,
                    request,
                    &io.client,
                    FetchPolicy {
                        headers_timeout: LIMIT,
                        idle_timeout: LIMIT,
                        max_attempts: 4,
                        max_body: None,
                    },
                    None,
                    |delay| {
                        assert_eq!(delay, Duration::from_secs(60));
                        sleeping.notify_one();
                        resume.notified()
                    },
                )
                .await
            })
        };

        server.reply("retry", BUSY).await;
        sleeping.notified().await;
        assert!(!io.request_slots.has_waiters());
        let other = asset(&io, &server, "during-backoff", None);
        server.reply("during-backoff", OK).await;
        assert_eq!(other.await.unwrap().unwrap().as_ref(), b"x");

        let blocker = io.request_slots.try_acquire().unwrap();
        let unowned = asset(&io, &server, "unowned", None);
        until(|| io.request_slots.waiting() == 1).await;
        let older = asset(&io, &server, "older-in-tier", Some("retry"));
        until(|| io.request_slots.waiting() == 2).await;
        // A different scene needs these bytes during backoff. Its retry must re-enter behind
        // older-in-tier but ahead of unowned, without keeping first-reader's top rank.
        let _reader = owners.try_register(Some("retry".to_owned())).unwrap();
        drop(first_reader);
        resume.notify_one();
        until(|| io.request_slots.waiting() == 3).await;
        let competitor = asset(&io, &server, "competitor", Some("competitor"));
        until(|| io.request_slots.waiting() == 4).await;
        // The retry is both older and initially better. Only the new keys give the competitor this grant.
        io.update_download_priorities([
            ("retry", LoadPriority::SCENE_PENDING),
            ("competitor", LoadPriority::TOP),
        ]);
        drop(blocker);
        server.reply("competitor", OK).await;
        server.reply("older-in-tier", OK).await;
        server.reply("retry", OK).await;
        server.reply("unowned", OK).await;
        assert_eq!(older.await.unwrap().unwrap().as_ref(), b"x");
        assert_eq!(unowned.await.unwrap().unwrap().as_ref(), b"x");
        assert_eq!(competitor.await.unwrap().unwrap().as_ref(), b"x");
        assert!(matches!(retry.await.unwrap(), Ok(response) if response.body == b"x"));
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 6);
        assert_eq!(io.request_metrics.retries.load(Ordering::Relaxed), 1);
        assert_eq!(
            io.request_metrics.status_failures.load(Ordering::Relaxed),
            1
        );
        assert_eq!(io.request_metrics.bytes.load(Ordering::Relaxed), 5);
        let downloads = io.download_stats();
        assert_eq!(downloads.bytes, 4, "only completed assets count here");
        assert!(downloads.mean_first_byte_ms().is_some());
        assert!(!io.request_slots.has_waiters());
        assert!(io.request_slots.try_acquire().is_some());
    })
    .await
    .expect("priority retry did not finish");
}

#[tokio::test]
async fn preview_delay_leaves_the_slot_free_and_shared_readers_can_cancel() {
    timeout(LIMIT, async {
        let mut io = ipfs();
        Arc::get_mut(&mut io).unwrap().is_preview = true;
        io.preview_delay_ms.store(60_000, Ordering::Relaxed);
        let server = Server::start().await;
        let first = shared(&io, &server, "preview", "first");
        let second = shared(&io, &server, "preview", "second");
        assert!(Arc::ptr_eq(&first.download, &second.download));
        assert_eq!(io.request_slots.available_permits(), 1);
        drop(first);
        assert_eq!(io.in_flight.lock_ignore_poison().len(), 1);
        drop(second);
        until(|| io.in_flight.lock_ignore_poison().is_empty()).await;
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 0);
        assert_eq!(io.request_slots.available_permits(), 1);
    })
    .await
    .expect("delayed download survived its last reader");
}

#[tokio::test]
async fn a_503_without_retry_after_is_retried_after_a_growing_wait() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let (_reader, attempts) = DownloadReaders::first(&io.request_slots, None, None, None);
        let waits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fetched = {
            let io = io.clone();
            let waits = waits.clone();
            let request = io.client.get(server.url("flaky")).build().unwrap();
            tokio::spawn(async move {
                io.fetch_request_inner(
                    attempts,
                    request,
                    &io.client,
                    FetchPolicy {
                        headers_timeout: LIMIT,
                        idle_timeout: LIMIT,
                        max_attempts: 4,
                        max_body: None,
                    },
                    None,
                    move |delay| {
                        waits.lock_ignore_poison().push(delay);
                        async {}
                    },
                )
                .await
            })
        };

        server.reply("flaky", UNAVAILABLE).await;
        server.reply("flaky", UNAVAILABLE).await;
        server.reply("flaky", OK).await;
        assert!(matches!(fetched.await.unwrap(), Ok(response) if response.body == b"x"));
        assert_eq!(
            *waits.lock_ignore_poison(),
            [Duration::from_millis(500), Duration::from_millis(1000)]
        );
    })
    .await
    .expect("the 503 retries did not finish");
}

/// A connection that breaks mid-request fails every download on it at once, as a CDN that
/// lost its origin does: each is asked for again after a growing wait.
#[tokio::test]
async fn a_broken_body_or_connection_is_asked_for_again_after_a_growing_wait() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let (_reader, attempts) = DownloadReaders::first(&io.request_slots, None, None, None);
        let waits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fetched = {
            let io = io.clone();
            let waits = waits.clone();
            let request = io.client.get(server.url("flaky")).build().unwrap();
            tokio::spawn(async move {
                io.fetch_request_inner(
                    attempts,
                    request,
                    &io.client,
                    FetchPolicy {
                        headers_timeout: LIMIT,
                        idle_timeout: LIMIT,
                        max_attempts: 4,
                        max_body: None,
                    },
                    None,
                    move |delay| {
                        waits.lock_ignore_poison().push(delay);
                        async {}
                    },
                )
                .await
            })
        };

        // a body cut short, a connection closed before any answer, a CDN without its origin
        server.reply("flaky", CUT).await;
        drop(server.next("flaky").await);
        server
            .reply("flaky", &status_only("520 Unknown Error"))
            .await;
        server.reply("flaky", OK).await;
        assert!(matches!(fetched.await.unwrap(), Ok(response) if response.body == b"x"));
        assert_eq!(
            *waits.lock_ignore_poison(),
            [500, 1000, 1500].map(Duration::from_millis)
        );
    })
    .await
    .expect("the broken attempts were not retried");
}

/// A failed body says what failed under reqwest's "error decoding response body".
#[tokio::test]
async fn a_body_error_names_its_sources() {
    timeout(Duration::from_secs(30), async {
        let io = ipfs();
        let server = Server::start().await;
        let download = asset(&io, &server, "cut", None);
        for _ in 0..MAX_ATTEMPTS {
            server.reply("cut", CUT).await;
        }
        let error = download
            .await
            .unwrap()
            .err()
            .expect("the body is cut short");
        let error = error.to_string();
        let (_, detail) = error
            .split_once("body stream error: ")
            .expect("a body stream error");
        assert!(detail.contains(": "), "{detail}");
    })
    .await
    .expect("the cut download did not fail");
}

#[tokio::test]
async fn a_content_fetch_uses_exactly_one_ticket_on_its_own_gate() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let previous = io.request_slots.ticket(None).seq;
        let request = io.client.get(server.url("content")).build().unwrap();
        let (content, ()) = tokio::join!(
            io.fetch_request(request, io.client.clone(), LIMIT, LIMIT, None),
            server.reply("content", OK),
        );
        assert!(matches!(content, Ok(response) if response.body == b"x"));
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(io.request_slots.ticket(None).seq, previous + 2);
        assert!(io.request_slots.try_acquire().is_some());
    })
    .await
    .expect("a content fetch blocked on its single slot");
}

#[tokio::test]
async fn dropping_shared_readers_withdraws_only_the_last_claim_of_each_owner() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        io.register_download_priority("near", LoadPriority::TOP);
        io.register_download_priority("mid", LoadPriority::SCENE_PENDING);
        let blocker = io.request_slots.try_acquire().unwrap();
        let far = shared(&io, &server, "shared", "far");
        until(|| io.request_slots.waiting() == 1).await;
        let near1 = shared(&io, &server, "shared", "near");
        let near2 = shared(&io, &server, "shared", "near");
        let mid = asset(&io, &server, "mid", Some("mid"));
        until(|| io.request_slots.waiting() == 3).await;
        drop(near1);
        assert_eq!(io.request_slots.waiting(), 3);
        drop(near2);
        assert_eq!(io.request_slots.waiting(), 2);
        drop(blocker);
        server.reply("mid", OK).await;
        server.reply("shared", OK).await;
        assert_eq!(mid.await.unwrap().unwrap().as_ref(), b"x");
        let mut result = far.result();
        assert!(matches!(&*result.wait_for(Option::is_some).await.unwrap(), Some(Ok(bytes)) if bytes.as_ref() == b"x"));
        assert!(io.in_flight.lock_ignore_poison().is_empty());
    }).await.expect("shared reader priority did not settle");
}

#[tokio::test]
async fn last_shared_reader_cancels_a_queued_attempt_and_a_retry_timer() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let blocker = io.request_slots.try_acquire().unwrap();
        let queued = shared(&io, &server, "queued", "scene");
        until(|| io.request_slots.has_waiters()).await;
        let queued_handle = queued.download.clone();
        drop(queued);
        until(|| !io.request_slots.has_waiters() && io.in_flight.lock_ignore_poison().is_empty())
            .await;
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 0);
        drop(queued_handle);
        drop(blocker);

        let sleeping = shared(&io, &server, "sleeping", "scene");
        server.reply("sleeping", BUSY).await;
        until(|| io.request_metrics.status_failures.load(Ordering::Relaxed) == 1).await;
        let sleeping_handle = sleeping.download.clone();
        drop(sleeping);
        until(|| io.in_flight.lock_ignore_poison().is_empty()).await;
        drop(sleeping_handle);
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
        assert_eq!(io.request_metrics.retries.load(Ordering::Relaxed), 0);
        assert!(io.request_slots.try_acquire().is_some());
    })
    .await
    .expect("a cancelled shared download retained its entry or permit");
}

#[tokio::test]
async fn immediate_timeout_retry_yields_to_an_older_unowned_request() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let request = io.client.get(server.url("retry")).build().unwrap();
        let blocker = io.request_slots.try_acquire().unwrap();
        let caller = io.clone();
        let retry = tokio::spawn(async move {
            caller
                .fetch_request(
                    request,
                    caller.client.clone(),
                    Duration::from_millis(500),
                    LIMIT,
                    None,
                )
                .await
        });
        until(|| io.request_slots.waiting() == 1).await;
        let other = asset(&io, &server, "waiting", None);
        until(|| io.request_slots.waiting() == 2).await;
        drop(blocker);
        let stalled = server.next("retry").await;
        server.reply("waiting", OK).await;
        server.reply("retry", OK).await;
        assert_eq!(other.await.unwrap().unwrap().as_ref(), b"x");
        assert!(matches!(retry.await.unwrap(), Ok(response) if response.body == b"x"));
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 3);
        assert_eq!(io.request_metrics.retries.load(Ordering::Relaxed), 1);
        drop(stalled);
    })
    .await
    .expect("immediate timeout retry did not rejoin the unowned queue");
}

#[tokio::test]
async fn a_stale_upgrade_cannot_revive_a_download_after_its_last_reader_left() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let old = shared(&io, &server, "same", "first-scene");
        server.reply("same", BUSY).await;
        until(|| io.request_metrics.status_failures.load(Ordering::Relaxed) == 1).await;
        let blocker = io.request_slots.try_acquire().unwrap();

        // A lookup upgraded the weak reference just before the last real reader left.
        let stale = old.download.clone();
        let mut old_result = old.result();
        drop(old);
        let (new, task) = io.share_download(CacheKey::Url("same".into()), 2, "same".into(),
            server.url("same"), Some("next-scene".into()));
        IoTaskPool::get().spawn_compat(task.expect("a generation with zero readers is terminal")).detach();
        assert!(!Arc::ptr_eq(&new.download, &stale));
        // A stale lookup can still hold the task handle when the last real reader goes.
        assert!(old_result.changed().await.is_err());
        drop(stale);
        until(|| io.request_slots.has_waiters()).await;
        assert_eq!(io.in_flight.lock_ignore_poison().len(), 1, "old cleanup must preserve the replacement");
        drop(blocker);
        server.reply("same", OK).await;
        let mut result = new.result();
        assert!(matches!(&*result.wait_for(Option::is_some).await.unwrap(), Some(Ok(bytes)) if bytes.as_ref() == b"x"));
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 2);
        assert_eq!(io.request_metrics.retries.load(Ordering::Relaxed), 0);
    }).await.expect("replacement did not get its own attempt");
}

fn cache_fixture(label: &str) -> (Arc<IpfsIo>, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "ipfs-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let mut io = ipfs();
    Arc::get_mut(&mut io).unwrap().default_fs_path = Some(dir.clone());
    (io, dir)
}

#[tokio::test]
async fn cache_writer_skips_a_stale_staging_file() {
    let (io, dir) = cache_fixture("stale-staging");
    let stale = dir.join(format!("asset.part-{}-0", std::process::id()));
    std::fs::write(&stale, b"other writer").unwrap();
    io.cache_bytes("asset", b"verified").await.unwrap();
    assert_eq!(std::fs::read(dir.join("asset")).unwrap(), b"verified");
    assert_eq!(std::fs::read(&stale).unwrap(), b"other writer");
    std::fs::remove_file(dir.join("asset")).unwrap();
    std::fs::remove_file(stale).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[tokio::test]
async fn failed_cache_publish_removes_its_staging_file() {
    let (io, dir) = cache_fixture("failed-publish");
    let destination = dir.join("blocked");
    std::fs::create_dir(&destination).unwrap();
    assert!(io.cache_bytes("blocked", b"bytes").await.is_err());
    std::fs::remove_dir(destination).unwrap();
    // Reject a left-over staging file even when rename failed.
    std::fs::remove_dir(dir).unwrap();
}

#[tokio::test]
async fn concurrent_writes_to_one_cache_key_publish_complete_files() {
    let (io, dir) = cache_fixture("concurrent-staging");
    let first = vec![1; 65536];
    let second = vec![2; 65536];
    let (a, b) = tokio::join!(
        io.cache_bytes("shared", &first),
        io.cache_bytes("shared", &second)
    );
    a.unwrap();
    b.unwrap();
    let cached = std::fs::read(dir.join("shared")).unwrap();
    assert!(cached == first || cached == second);
    std::fs::remove_file(dir.join("shared")).unwrap();
    // Every writer cleaned up its staging file.
    std::fs::remove_dir(dir).unwrap();
}

#[tokio::test]
async fn shared_downloads_keep_arrival_order_when_workers_poll_in_reverse() {
    use std::future::{poll_fn, Future};
    use std::task::Poll;

    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let share = |name: &str| {
            io.share_download(
                CacheKey::Url(name.into()),
                1,
                name.into(),
                server.url(name),
                Some("scene".into()),
            )
        };
        let (_first_reader, first) = share("first");
        let (_second_reader, second) = share("second");
        let mut second = Box::pin(second.unwrap());
        poll_fn(|cx| {
            assert!(second.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        tokio::join!(first.unwrap(), second, async {
            server.reply("first", OK).await;
            server.reply("second", OK).await;
        });
    })
    .await
    .expect("shared downloads did not finish in FIFO order");
}

#[test]
fn only_a_url_download_leaves_the_browser_cache_out() {
    let face = "https://profile-images.example/entities/bafy/face.png";
    let url_key = IpfsPath::new_from_url(face, "png")
        .cache_key(&IpfsContext::default())
        .expect("a url read has a key");
    assert!(matches!(url_key, CacheKey::Url(_)));
    assert!(skips_browser_cache(Some(&url_key)));
    // the browser's cache is the only one a read without a key has on web
    assert!(!skips_browser_cache(None));
    assert!(!skips_browser_cache(Some(&CacheKey::Content(
        "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi".to_owned()
    ))));
}

/// Whether the load that failed with `error` may pass when asked again.
fn may_pass(error: AssetReaderError) -> bool {
    may_pass_on_retry(&bevy::asset::AssetLoadError::from(error))
}

/// A download that fails for a reason that may pass says so; one the server answered with a
/// definitive status does not. A content server in an outage answers 5xx, or cuts a body short,
/// and serves the same file a moment later.
#[tokio::test]
async fn a_failed_download_says_whether_asking_again_may_pass() {
    // the 520 and the cut body are each asked for four times, after waits of 3 seconds in all
    timeout(Duration::from_secs(30), async {
        let io = ipfs();
        let server = Server::start().await;
        for (path, response, expected, attempts) in [
            (
                "unknown",
                status_only("520 Unknown Error"),
                true,
                MAX_ATTEMPTS,
            ),
            (
                "internal",
                status_only("500 Internal Server Error"),
                true,
                1,
            ),
            ("busy", status_only("429 Too Many Requests"), true, 1),
            ("forbidden", status_only("403 Forbidden"), true, 1),
            ("cut", CUT.to_vec(), true, MAX_ATTEMPTS),
            ("missing", status_only("404 Not Found"), false, 1),
            ("gone", status_only("410 Gone"), false, 1),
        ] {
            let download = asset(&io, &server, path, None);
            for _ in 0..attempts {
                server.reply(path, &response).await;
            }
            let error = download.await.unwrap().err().expect(path);
            assert_eq!(may_pass(error), expected, "{path}");
        }
        // nothing listens where the file is asked for
        let closed = Server::start().await;
        let url = closed.url("refused");
        drop(closed);
        let error = io
            .clone()
            .download(1, "refused".into(), url, None, None)
            .await
            .err()
            .expect("nothing answers");
        assert!(may_pass(error));
        // a failure that is not a download's does not say it may pass
        assert!(!may_pass(AssetReaderError::NotFound("absent".into())));
        assert!(!may_pass(AssetReaderError::Io(Arc::new(
            std::io::Error::other("another reader's error")
        ))));
    })
    .await
    .expect("the downloads did not fail");
}

/// A repeat request answered from memory may pass when the failure it repeats may.
#[tokio::test]
async fn a_repeat_of_a_failure_that_may_pass_may_pass() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        let request = format!("contents/{MISSING}");
        let internal = status_only("500 Internal Server Error");
        let (first, ()) = tokio::join!(
            async { io.read(&path).await.map(|_| ()) },
            server.reply(&request, &internal)
        );
        assert!(may_pass(first.unwrap_err()));
        let second = io.read(&path).await.map(|_| ()).unwrap_err();
        assert!(
            second.to_string().contains("repeat request for failed"),
            "{second}"
        );
        assert!(may_pass(second));
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
    })
    .await
    .expect("the repeat was not answered from memory");
}

fn status_only(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

/// A content download keyed by `key`, run to its failure.
async fn fail_shared(
    io: &Arc<IpfsIo>,
    server: &Server,
    path: &str,
    key: CacheKey,
    status: &str,
) -> AssetReaderError {
    let (reader, task) = io.share_download(key, 1, path.into(), server.url(path), None);
    IoTaskPool::get().spawn_compat(task.unwrap()).detach();
    server.reply(path, &status_only(status)).await;
    let mut result = reader.result();
    let result = result
        .wait_for(Option::is_some)
        .await
        .unwrap()
        .clone()
        .unwrap();
    result.err().expect("the download failed")
}

#[tokio::test]
async fn a_content_hash_that_answers_a_client_error_is_remembered_for_the_session() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let later = Instant::now() + Duration::from_secs(3600);
        for (path, status, code) in [
            ("missing", "404 Not Found", 404),
            ("gone", "410 Gone", 410),
            ("bad", "400 Bad Request", 400),
        ] {
            let key = CacheKey::Content(format!("bafk{path}"));
            let error = fail_shared(&io, &server, path, key, status).await;
            assert!(error.to_string().contains(&code.to_string()), "{error}");
            let repeat =
                io.failed_remotes
                    .lock_ignore_poison()
                    .repeat(&server.url(path), later, true);
            assert_eq!(
                repeat,
                Some(Repeat::Session(
                    reqwest::StatusCode::from_u16(code).unwrap()
                )),
                "{path}"
            );
        }
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 3);
    })
    .await
    .expect("definitive failures were not remembered");
}

#[tokio::test]
async fn transient_and_url_keyed_failures_keep_the_retry_window() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let mut urls = Vec::new();
        for (path, status) in [
            ("timeout", "408 Request Timeout"),
            ("busy", "429 Too Many Requests"),
            ("forbidden", "403 Forbidden"),
        ] {
            let key = CacheKey::Content(format!("bafk{path}"));
            fail_shared(&io, &server, path, key, status).await;
            urls.push(server.url(path));
        }
        fail_shared(
            &io,
            &server,
            "missing-url",
            CacheKey::Url("missing-url".into()),
            "404 Not Found",
        )
        .await;
        urls.push(server.url("missing-url"));
        let uncached = asset(&io, &server, "uncached", None);
        server
            .reply("uncached", &status_only("404 Not Found"))
            .await;
        assert!(uncached.await.unwrap().is_err());
        urls.push(server.url("uncached"));

        let mut failed = io.failed_remotes.lock_ignore_poison();
        for url in &urls {
            assert_eq!(
                failed.repeat(url, Instant::now(), false),
                Some(Repeat::Recent),
                "{url}"
            );
            assert_eq!(
                failed.repeat(url, Instant::now() + Duration::from_secs(11), false),
                None,
                "{url}"
            );
        }
        assert_eq!(failed.session_len(), 0);
        drop(failed);
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 5);
    })
    .await
    .expect("transient failures were not kept for the retry window");
}

const SCENE: &str = "bafkreiscene";
const MISSING: &str = "bafkreimissing";

/// A realm on `server` with one scene whose `missing.png` is [`MISSING`]; returns its path.
async fn loopback_realm(io: &Arc<IpfsIo>, server: &Server) -> PathBuf {
    let about = ServerAbout {
        content: Some(EndpointConfig {
            healthy: true,
            public_url: format!("http://{}", server.0.local_addr().unwrap()),
        }),
        ..Default::default()
    };
    {
        let mut context = io.context.write().await;
        context.about = Some(about.clone());
        context.entities.insert(
            SCENE.to_owned(),
            IpfsEntity {
                collection: ContentMap::new_single("missing.png".to_owned(), MISSING.to_owned()),
                metadata: None,
            },
        );
    }
    io.realm_config_sender.send_replace(Some(RealmConfig {
        about_url: String::new(),
        address: String::new(),
        about,
        connected: true,
        secret: None,
        spawn_parcel: None,
    }));
    PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
        SCENE.to_owned(),
        "missing.png".to_owned(),
    )))
}

/// One read of the missing file, answered by `server` with a 404.
async fn read_missing(
    io: &Arc<IpfsIo>,
    server: &Server,
    path: &Path,
) -> Result<(), AssetReaderError> {
    let request = format!("contents/{MISSING}");
    let not_found = status_only("404 Not Found");
    let (read, ()) = tokio::join!(
        async { io.read(path).await.map(|_| ()) },
        server.reply(&request, &not_found)
    );
    read
}

#[tokio::test]
async fn a_preview_client_asks_again_for_a_missing_file_at_once() {
    timeout(LIMIT, async {
        let mut io = ipfs();
        Arc::get_mut(&mut io).unwrap().is_preview = true;
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        for _ in 0..2 {
            assert!(read_missing(&io, &server, &path).await.is_err());
        }
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 2);
        assert_eq!(io.failed_remotes.lock_ignore_poison().session_len(), 0);
    })
    .await
    .expect("preview did not ask again");
}

#[tokio::test]
async fn a_preview_client_does_not_keep_a_content_failure_for_the_session() {
    timeout(LIMIT, async {
        let mut io = ipfs();
        Arc::get_mut(&mut io).unwrap().is_preview = true;
        let server = Server::start().await;
        let key = CacheKey::Content("bafkmissing".into());
        fail_shared(&io, &server, "missing", key, "404 Not Found").await;
        let mut failed = io.failed_remotes.lock_ignore_poison();
        assert_eq!(failed.session_len(), 0);
        assert_eq!(
            failed.repeat(&server.url("missing"), Instant::now(), false),
            Some(Repeat::Recent)
        );
    })
    .await
    .expect("preview kept a session failure");
}

fn seed_session_404(io: &Arc<IpfsIo>, server: &Server) {
    seed_session_404_at(io, server, Instant::now());
}

fn seed_session_404_at(io: &Arc<IpfsIo>, server: &Server, at: Instant) {
    let url = format!(
        "http://{}/contents/{MISSING}",
        server.0.local_addr().unwrap()
    );
    io.failed_remotes
        .lock_ignore_poison()
        .record(url, Some(reqwest::StatusCode::NOT_FOUND), at);
}

#[tokio::test]
async fn a_session_failure_is_answered_by_read_without_a_request() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        seed_session_404(&io, &server);
        // a loopback read has no content key, so the entry answers it only within the retry window
        let error = io.read(&path).await.map(|_| ()).unwrap_err();
        assert!(
            error.to_string().contains("repeat request for failed"),
            "{error}"
        );
        assert!(timeout(Duration::from_millis(200), server.0.accept())
            .await
            .is_err());
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 0);
    })
    .await
    .expect("a session failure was not answered from memory");
}

#[tokio::test]
async fn a_session_failure_answers_only_content_reads() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        let long_ago = Instant::now().checked_sub(Duration::from_secs(11)).unwrap();
        seed_session_404_at(&io, &server, long_ago);
        // a loopback read has no content key, so the entry is not its answer
        assert!(read_missing(&io, &server, &path).await.is_err());
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
        let url = format!(
            "http://{}/contents/{MISSING}",
            server.0.local_addr().unwrap()
        );
        assert_eq!(
            io.failed_remotes
                .lock_ignore_poison()
                .repeat(&url, Instant::now(), true),
            Some(Repeat::Session(reqwest::StatusCode::NOT_FOUND))
        );
    })
    .await
    .expect("a session failure answered a read that is not a content read");
}

#[tokio::test]
async fn a_successful_download_clears_a_failure_of_its_url() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let url = server.url("found");
        io.failed_remotes.lock_ignore_poison().record(
            url.clone(),
            Some(reqwest::StatusCode::NOT_FOUND),
            Instant::now(),
        );
        let download = asset(&io, &server, "found", None);
        server.reply("found", OK).await;
        assert!(download.await.unwrap().is_ok());
        let mut failed = io.failed_remotes.lock_ignore_poison();
        assert_eq!(failed.repeat(&url, Instant::now(), true), None);
        assert_eq!(failed.session_len(), 0);
    })
    .await
    .expect("a success did not clear the failure");
}

#[tokio::test]
async fn a_preview_client_ignores_a_session_failure() {
    timeout(LIMIT, async {
        let mut io = ipfs();
        Arc::get_mut(&mut io).unwrap().is_preview = true;
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        seed_session_404(&io, &server);
        assert!(read_missing(&io, &server, &path).await.is_err());
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
    })
    .await
    .expect("preview did not ask again");
}

#[tokio::test]
async fn a_loopback_404_is_answered_from_memory_only_within_the_retry_window() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        let first = read_missing(&io, &server, &path).await.unwrap_err();
        let second = io.read(&path).await.map(|_| ()).unwrap_err();
        assert!(
            second.to_string().contains("repeat request for failed"),
            "{second}"
        );
        // the repeat of a definitive status is one too
        assert!(!may_pass(first));
        assert!(!may_pass(second));
        assert!(timeout(Duration::from_millis(200), server.0.accept())
            .await
            .is_err());
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
        let url = format!(
            "http://{}/contents/{MISSING}",
            server.0.local_addr().unwrap()
        );
        assert_eq!(
            io.failed_remotes.lock_ignore_poison().repeat(
                &url,
                Instant::now() + Duration::from_secs(11),
                false
            ),
            None
        );
    })
    .await
    .expect("loopback failure was not answered from memory");
}

#[tokio::test]
async fn a_poisoned_failure_memory_keeps_answering() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        let poisoner = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    let _held = io.failed_remotes.lock_ignore_poison();
                    panic!("poison the failure memory");
                })
                .join()
        });
        assert!(poisoner.is_err());
        assert!(io.failed_remotes.is_poisoned());
        assert!(read_missing(&io, &server, &path).await.is_err());
        let second = io.read(&path).await.map(|_| ()).unwrap_err();
        assert!(
            second.to_string().contains("repeat request for failed"),
            "{second}"
        );
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
    })
    .await
    .expect("a poisoned failure memory stopped answering");
}

/// One shared download of `path` keyed by `key`, answered with [`OK`] (the byte `x`).
async fn download_x(
    io: &Arc<IpfsIo>,
    server: &Server,
    path: &str,
    key: CacheKey,
) -> Result<SharedBytes, AssetReaderError> {
    let (reader, task) = io.share_download(key, 1, path.into(), server.url(path), None);
    IoTaskPool::get().spawn_compat(task.unwrap()).detach();
    server.reply(path, OK).await;
    let mut result = reader.result();
    let result = result.wait_for(Option::is_some).await.unwrap().clone();
    result.unwrap()
}

#[tokio::test]
async fn a_download_that_does_not_match_its_hash_fails_and_is_not_cached() {
    timeout(LIMIT, async {
        let (io, dir) = cache_fixture("hash-mismatch");
        let server = Server::start().await;
        let hash = crate::content_hash::raw_cid(b"y");
        let error = download_x(&io, &server, "other", CacheKey::Content(hash.clone()))
            .await
            .err()
            .expect("bytes that are not the hash's fail the read");
        assert!(error.to_string().contains("does not hash to"), "{error}");
        // a whole body with other bytes: a stored file that is broken or chunked another way,
        // which asking again does not change
        assert!(!may_pass(error));
        assert!(!dir.join(&hash).exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(dir).unwrap();
    })
    .await
    .expect("the mismatched download did not finish");
}

#[tokio::test]
async fn a_hash_mismatch_is_asked_for_again_after_the_retry_window() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let url = server.url("flaky");
        let wrong = CacheKey::Content(crate::content_hash::raw_cid(b"y"));
        assert!(download_x(&io, &server, "flaky", wrong).await.is_err());
        {
            let mut failed = io.failed_remotes.lock_ignore_poison();
            assert_eq!(
                failed.repeat(&url, Instant::now(), true),
                Some(Repeat::Recent)
            );
            assert_eq!(
                failed.repeat(&url, Instant::now() + Duration::from_secs(11), true),
                None
            );
            assert_eq!(failed.session_len(), 0);
            assert!(!failed.may_pass(&url));
        }
        // the next download of the url, answered with the right bytes, is read
        let right = CacheKey::Content(crate::content_hash::raw_cid(b"x"));
        let bytes = download_x(&io, &server, "flaky", right).await.unwrap();
        assert_eq!(bytes.as_ref(), b"x");
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 2);
    })
    .await
    .expect("a hash mismatch was not retried");
}

#[tokio::test]
async fn a_download_that_matches_its_hash_is_read_and_cached() {
    timeout(LIMIT, async {
        let (io, dir) = cache_fixture("hash-match");
        let server = Server::start().await;
        let hash = crate::content_hash::raw_cid(b"x");
        let bytes = download_x(&io, &server, "same", CacheKey::Content(hash.clone()))
            .await
            .unwrap();
        assert_eq!(bytes.as_ref(), b"x");
        assert_eq!(std::fs::read(dir.join(&hash)).unwrap(), b"x");
        std::fs::remove_file(dir.join(&hash)).unwrap();
        std::fs::remove_dir(dir).unwrap();
    })
    .await
    .expect("the matching download did not finish");
}

#[tokio::test]
async fn a_name_the_hash_check_cannot_verify_is_read_and_not_cached() {
    timeout(LIMIT, async {
        let (io, dir) = cache_fixture("hash-unknown");
        let server = Server::start().await;
        // not a hash `content_hash` computes: a realm's own name, a cid of another codec or hash
        let short_qm = "Qm".to_owned() + &crate::content_hash::raw_cid(b"y")[2..20];
        let blake3 = "bafkr4i".to_owned() + &crate::content_hash::raw_cid(b"y")[7..];
        for name in ["realm-file-1".to_owned(), short_qm, blake3] {
            let key = CacheKey::Content(name.clone());
            let bytes = download_x(&io, &server, &name, key).await.unwrap();
            assert_eq!(bytes.as_ref(), b"x", "{name}");
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(io.failed_remotes.lock_ignore_poison().session_len(), 0);
        std::fs::remove_dir(dir).unwrap();
    })
    .await
    .expect("an unverifiable download did not finish");
}

#[tokio::test]
async fn a_prefix_reads_only_the_first_bytes_of_a_host_that_sends_the_whole_body() {
    let server = Server::start().await;
    let remote = server.url("media");
    let io = ipfs();
    let fetch = tokio::spawn(async move { io.fetch_prefix(&remote, 4, None).await });

    let (socket, _) = server.0.accept().await.unwrap();
    let mut request = BufReader::new(socket);
    let mut line = String::new();
    let mut range = None;
    loop {
        line.clear();
        assert!(request.read_line(&mut line).await.unwrap() > 0);
        if line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("range") {
                range = Some(value.trim().to_owned());
            }
        }
    }
    // the range is asked for and ignored: the whole body follows
    let body = [7u8; 64];
    let mut socket = request.into_inner();
    socket
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let _ = socket.write_all(&body).await;

    let prefix = timeout(LIMIT, fetch).await.unwrap().unwrap().unwrap();
    assert_eq!(range.as_deref(), Some("bytes=0-3"));
    assert_eq!(prefix, vec![7u8; 4]);
}

#[test]
fn a_prefix_load_keeps_its_length_in_its_asset_path() {
    let path = IpfsPath::new_from_url("https://example.org/a.gif", "nftmedia")
        .with_keyvalue(IpfsKey::Prefix, "32".to_owned());
    let parsed = IpfsPath::new_from_path(&PathBuf::from(&path))
        .unwrap()
        .unwrap();
    assert_eq!(parsed.prefix_len(), Some(32));
    assert_eq!(
        IpfsPath::new_from_url("https://example.org/a.gif", "image").prefix_len(),
        None
    );
}

const GRANT: &str = "v1.payload.mac";

/// A realm on `server` with a draft collection whose files are read under a granted private
/// prefix; returns the path of its `model.glb`.
async fn private_collection(io: &Arc<IpfsIo>, server: &Server) -> PathBuf {
    loopback_realm(io, server).await;
    io.add_private_prefix(&server.url("v1/storage/"));
    {
        let mut context = io.context.write().await;
        context.entities.insert(
            "builder-preview-item".to_owned(),
            IpfsEntity {
                collection: ContentMap::new_single("model.glb".to_owned(), MISSING.to_owned()),
                metadata: None,
            },
        );
        context.modifiers.insert(
            "builder-preview-item".to_owned(),
            IpfsModifier {
                base_url: Some(server.url(&format!("v1/storage/preview/{GRANT}/contents/"))),
            },
        );
    }
    PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
        "builder-preview-item".to_owned(),
        "model.glb".to_owned(),
    )))
}

#[test]
fn a_private_remote_is_never_cached_and_a_public_one_on_the_same_server_is() {
    let io = ipfs();
    io.add_private_prefix("https://builder-api.example.test/v1/storage/");
    let key = || Some(CacheKey::Content("bafkreifile".to_owned()));
    assert!(io
        .cache_key_for(
            key(),
            "https://builder-api.example.test/v1/storage/preview/g/contents/bafkreifile"
        )
        .is_none());
    assert!(io
        .cache_key_for(
            key(),
            "https://builder-api.example.test/v1/assets/bafkreifile"
        )
        .is_some());
}

#[tokio::test]
async fn a_private_401_is_reported_once_and_not_remembered_for_the_session() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = private_collection(&io, &server).await;
        let request = format!("v1/storage/preview/{GRANT}/contents/{MISSING}");
        let unauthorized = status_only("401 Unauthorized");
        for _ in 0..2 {
            let (read, ()) = tokio::join!(
                async { io.read(&path).await.map(|_| ()) },
                server.reply(&request, &unauthorized)
            );
            let error = read.expect_err("a refused read fails");
            assert!(!error.to_string().contains(GRANT), "{error}");
        }
        // asked again at once: a re-minted grant may already have replaced the prefix
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 2);
        assert_eq!(io.failed_remotes.lock_ignore_poison().session_len(), 0);
        assert_eq!(
            io.take_private_denied(),
            [server.url(&format!("v1/storage/preview/{GRANT}/contents/"))]
        );
        assert!(io.take_private_denied().is_empty());
        assert_eq!(io.private_reads().denied, 2);
    })
    .await
    .expect("the private read did not finish");
}

async fn read_all(io: &Arc<IpfsIo>, path: &Path) -> Result<Vec<u8>, AssetReaderError> {
    let mut reader = io.read(path).await?;
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await.unwrap();
    Ok(bytes)
}

#[tokio::test]
async fn a_private_read_is_answered_and_counted() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = private_collection(&io, &server).await;
        let request = format!("v1/storage/preview/{GRANT}/contents/{MISSING}");
        let (read, ()) = tokio::join!(read_all(&io, &path), server.reply(&request, OK));
        assert_eq!(read.unwrap(), b"x");
        assert_eq!(io.private_reads(), crate::PrivateReads { ok: 1, denied: 0 });
        assert!(io.take_private_denied().is_empty());
    })
    .await
    .expect("the private read did not finish");
}

#[tokio::test]
async fn an_inline_document_is_answered_without_a_request() {
    timeout(LIMIT, async {
        let io = ipfs();
        {
            let mut context = io.context.write().await;
            context.entities.insert(
                "builder-preview-item".to_owned(),
                IpfsEntity {
                    collection: ContentMap::new_single(
                        "collectible.wearable".to_owned(),
                        "inline-doc-builder-preview-item".to_owned(),
                    ),
                    metadata: None,
                },
            );
            context.inline.insert(
                "inline-doc-builder-preview-item".to_owned(),
                (
                    "builder-preview-item".to_owned(),
                    b"{\"id\":\"doc\"}".to_vec().into(),
                ),
            );
        }
        let path = PathBuf::from(&IpfsPath::new(IpfsType::new_content_file(
            "builder-preview-item".to_owned(),
            "collectible.wearable".to_owned(),
        )));
        // no realm is connected and no server listens: only memory can answer
        assert_eq!(read_all(&io, &path).await.unwrap(), b"{\"id\":\"doc\"}");
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 0);
    })
    .await
    .expect("the inline read waited for a realm");
}

#[tokio::test]
async fn a_scene_naming_an_inline_documents_hash_gets_nothing_from_memory() {
    timeout(LIMIT, async {
        let io = ipfs();
        let server = Server::start().await;
        let path = loopback_realm(&io, &server).await;
        io.context.write().await.inline.insert(
            MISSING.to_owned(),
            (
                "builder-preview-item".to_owned(),
                b"{\"id\":\"doc\"}".to_vec().into(),
            ),
        );
        assert!(read_missing(&io, &server, &path).await.is_err());
        assert_eq!(io.request_metrics.attempts.load(Ordering::Relaxed), 1);
    })
    .await
    .expect("a scene read was answered from another collection's document");
}

#[test]
fn rebase_moves_every_collection_on_the_old_base() {
    let io = ipfs();
    let old = "https://builder-api.example.test/v1/storage/preview/a/contents/";
    let new = "https://builder-api.example.test/v1/storage/preview/b/contents/";
    for (hash, base) in [
        ("builder-preview-item", old),
        ("builder-preview-item-sw-male", old),
        ("other", "https://peer.example.test/contents/"),
    ] {
        io.add_collection(
            hash.to_owned(),
            ContentMap::default(),
            Some(IpfsModifier {
                base_url: Some(base.to_owned()),
            }),
            None,
        );
    }
    assert_eq!(io.rebase(old, new), 2);
    let context = io.context.blocking_read();
    assert_eq!(
        context
            .contents_base_url("builder-preview-item-sw-male")
            .as_deref(),
        Some(new)
    );
    assert_eq!(
        context.contents_base_url("other").as_deref(),
        Some("https://peer.example.test/contents/")
    );
}
