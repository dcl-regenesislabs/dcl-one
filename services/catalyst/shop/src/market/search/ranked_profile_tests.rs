use super::*;
use crate::market::tests::support::state_with_empty_readers;
use sqlx::{PgConnection, PgPool};

async fn admit_mirror_profiles(pool: &sqlx::PgPool) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror,network,source_url,last_complete_pass_at)
        SELECT m,n,'test',timezone('UTC',now()) FROM unnest(ARRAY['collections','items']) m
        CROSS JOIN unnest(ARRAY['ethereum','matic']) n",
    )
    .execute(pool)
    .await
    .unwrap();
}

/// A recorder of the profile series ([`FAMILIES`]) for this thread.
pub(super) fn profile_series() -> dcl_metrics::PrometheusRecorder {
    dcl_metrics::Registry::new(&[FAMILIES])
        .unwrap()
        .builder(dcl_metrics::PrometheusBuilder::new())
        .unwrap()
        .build_recorder()
}

/// Asserts that `handle` rendered every line of `lines`, and that, for each
/// caller, the seeks counted as failed are exactly the answers counted as
/// `kept` or `none`: a path that counts one series and not the other fails.
pub(super) fn assert_rendered(handle: &dcl_metrics::PrometheusHandle, lines: &[&str]) {
    let rendered = handle.render();
    for line in lines {
        assert!(rendered.contains(line), "missing {line}:\n{rendered}");
    }
    let mut failed = HashMap::<String, f64>::new();
    let mut fell_back = HashMap::<String, f64>::new();
    for line in rendered.lines().filter(|line| !line.starts_with('#')) {
        let Some((series, value)) = line.rsplit_once(' ') else {
            continue;
        };
        let caller = series
            .split("caller=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_default()
            .to_owned();
        let value: f64 = value.parse().unwrap();
        if series.starts_with("catalyst_shop_ranked_profile_seek_failures_total{") {
            *failed.entry(caller).or_default() += value;
        } else if series.starts_with("catalyst_shop_ranked_profiles_total{")
            && (series.contains(r#"answer="kept""#) || series.contains(r#"answer="none""#))
        {
            *fell_back.entry(caller).or_default() += value;
        }
    }
    assert_eq!(failed, fell_back, "failed seeks vs fallbacks:\n{rendered}");
}

#[tokio::test]
async fn ranked_profiles_releases_a_blocked_preflight_connection() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE shop.collection_projection IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    assert!(
        ranked_profiles(&state, Caller::Creators, "mirror", &["missing".to_string()])
            .await
            .is_none()
    );
    // The lock held the exchange past its deadline, and nothing was kept.
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="creators",reason="query"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="creators",answer="none"} 1"#,
        ],
    );
    // The blocker still owns one connection. The seek must release the other.
    tokio::time::timeout(
        Duration::from_secs(2),
        sqlx::query("SELECT 1").execute(&pool),
    )
    .await
    .expect("seek released its backend")
    .unwrap();
    lock.rollback().await.unwrap();
    assert_eq!(
        ranked_profiles(&state, Caller::Creators, "mirror", &["missing".to_string()]).await,
        Some(HashMap::new()),
        "the same page can seek immediately after its deadline"
    );
    assert_rendered(
        &series,
        &[r#"catalyst_shop_ranked_profiles_total{caller="creators",answer="seek"} 1"#],
    );
}

#[tokio::test]
async fn ranked_profiles_can_seek_immediately_after_a_source_handover() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let addresses = ["missing".to_string()];
    assert!(
        ranked_profiles(
            &state,
            Caller::Unified,
            "index:ethereum|index:matic",
            &addresses
        )
        .await
        .is_none()
    );
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="unified",reason="sources_changed"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="unified",answer="none"} 1"#,
        ],
    );
    assert_eq!(
        ranked_profiles(&state, Caller::Unified, "mirror", &addresses).await,
        Some(HashMap::new())
    );
    assert_rendered(
        &series,
        &[r#"catalyst_shop_ranked_profiles_total{caller="unified",answer="seek"} 1"#],
    );
}

/// A catalogue that refuses profile reads fails the seek as `unavailable`,
/// not as an error: the page answers without inline profiles.
#[tokio::test]
async fn ranked_profiles_count_a_refused_catalogue_as_unavailable() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(pool.clone())).await;
    assert!(
        ranked_profiles(&state, Caller::Trending, "mirror", &["missing".to_string()])
            .await
            .is_none()
    );
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="trending",reason="unavailable"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="trending",answer="none"} 1"#,
        ],
    );
}

#[tokio::test]
async fn concurrent_ranked_profiles_share_one_admitted_read() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let held = pool.acquire().await.unwrap();
    let ids = ["missing".to_string()];
    let leader = ranked_profiles(&state, Caller::Creators, "mirror", &ids);
    let follower = ranked_profiles(&state, Caller::Creators, "mirror", &ids);
    tokio::pin!(leader, follower);
    assert!(futures::poll!(&mut leader).is_pending());
    assert!(futures::poll!(&mut follower).is_pending());
    drop(held);
    assert_eq!(leader.await, Some(HashMap::new()));

    // Occupy the only connection. The overlapping caller can finish only
    // from the leader's result. It cannot run another preflight.
    let _held = pool.acquire().await.unwrap();
    assert_eq!(follower.await, Some(HashMap::new()));
}

#[tokio::test]
async fn ranked_profiles_keep_the_reader_when_the_first_caller_disconnects() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.active_pointers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();

    let caller_state = Arc::clone(&state);
    let first = tokio::spawn(async move {
        ranked_profiles(
            &caller_state,
            Caller::Creators,
            "mirror",
            &["missing".into()],
        )
        .await
    });
    wait_for_locked_profile(&mut lock).await;

    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    assert!(
        state.readers.ranked_profile_reader.try_lock().is_err(),
        "the database still has the first read"
    );
    let ids = ["missing".into()];
    let follower = ranked_profiles(&state, Caller::Creators, "mirror", &ids);
    tokio::pin!(follower);
    assert!(futures::poll!(&mut follower).is_pending());
    lock.rollback().await.unwrap();
    assert_eq!(follower.await, Some(HashMap::new()));
}

async fn wait_for_locked_profile(c: &mut PgConnection) {
    tokio::time::timeout(DIRECTORY_WAIT, async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted
             AND database = (SELECT oid FROM pg_database WHERE datname=current_database())
             AND relation = 'content.active_pointers'::regclass)",
        )
        .fetch_one(&mut *c)
        .await
        .unwrap()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the first caller reached the locked SELECT");
}

#[tokio::test]
async fn ranked_profiles_wake_a_same_page_follower_ahead_of_an_unrelated_page() {
    let Some(pool) = crate::db::scratch::isolated_pool(4).await else {
        return;
    };
    admit_mirror_profiles(&pool).await;
    let state = state_with_empty_readers(Some(pool.clone())).await;
    let mut profile_lock = pool.begin().await.unwrap();
    let mut gate_lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.active_pointers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *profile_lock)
        .await
        .unwrap();
    let a = ["a".to_string()];
    let b = ["b".to_string()];
    let first = ranked_profiles(&state, Caller::Creators, "mirror", &a);
    tokio::pin!(first);
    assert!(futures::poll!(&mut first).is_pending());
    wait_for_locked_profile(&mut profile_lock).await;

    let unrelated = ranked_profiles(&state, Caller::Creators, "mirror", &b);
    let same_page = ranked_profiles(&state, Caller::Creators, "mirror", &a);
    tokio::pin!(unrelated, same_page);
    assert!(futures::poll!(&mut unrelated).is_pending());
    assert!(futures::poll!(&mut same_page).is_pending());
    // A already passed this gate. B will block here as soon as A publishes.
    let (release, acquire) = tokio::join!(
        profile_lock.rollback(),
        sqlx::query("LOCK TABLE shop.collection_projection IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *gate_lock)
    );
    release.unwrap();
    acquire.unwrap();
    assert_eq!(first.await, Some(HashMap::new()));
    assert!(futures::poll!(&mut unrelated).is_pending());
    assert_eq!(same_page.await, Some(HashMap::new()));
    gate_lock.rollback().await.unwrap();
    assert_eq!(unrelated.await, Some(HashMap::new()));
}

async fn relay_replies(
    client: tokio::net::TcpStream,
    server: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    mut pause: tokio::sync::watch::Receiver<bool>,
    stalled: tokio::sync::oneshot::Sender<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut client_in, mut client_out) = client.into_split();
    let (mut server_in, mut server_out) = tokio::io::split(server);
    let replies = async {
        let mut stalled = Some(stalled);
        let mut bytes = [0; 8192];
        loop {
            let count = server_in.read(&mut bytes).await?;
            if count == 0 {
                return Ok::<_, std::io::Error>(());
            }
            if *pause.borrow_and_update() {
                if let Some(ack) = stalled.take() {
                    let _ = ack.send(());
                }
                if pause.wait_for(|hold| !hold).await.is_err() {
                    return Ok(());
                }
            }
            client_out.write_all(&bytes[..count]).await?;
        }
    };
    let _ = tokio::join!(tokio::io::copy(&mut client_in, &mut server_out), replies);
}

#[tokio::test]
async fn ranked_profiles_discard_a_stalled_reply_and_recover_on_another_connection() {
    use sqlx::ConnectOptions;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tokio::net::{TcpListener, TcpStream};
    let Some(observer) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    admit_mirror_profiles(&observer).await;
    let target = observer.connect_options();
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let mut url = target.to_url_lossy();
    url.set_host(Some("127.0.0.1")).unwrap();
    url.set_port(Some(listener.local_addr().unwrap().port()))
        .unwrap();
    let (pause, hold) = tokio::sync::watch::channel(false);
    let (stalled, observed) = tokio::sync::oneshot::channel();
    let upstream = Arc::clone(&target);
    // Only the first pool connection uses the relay. Replacement connections
    // use the ordinary scratch database, with the same one-connection limit.
    let relay = tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        #[cfg(unix)]
        if let Some(dir) = upstream
            .get_socket()
            .map(std::path::PathBuf::as_path)
            .or_else(|| {
                upstream
                    .get_host()
                    .starts_with('/')
                    .then(|| std::path::Path::new(upstream.get_host()))
            })
        {
            let server = tokio::net::UnixStream::connect(
                dir.join(format!(".s.PGSQL.{}", upstream.get_port())),
            )
            .await
            .unwrap();
            return relay_replies(client, server, hold, stalled).await;
        }
        let server = TcpStream::connect((upstream.get_host(), upstream.get_port()))
            .await
            .unwrap();
        relay_replies(client, server, hold, stalled).await;
    });
    let pool: PgPool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(PgConnectOptions::from_url(&url).unwrap())
        .await
        .unwrap();
    let state = state_with_empty_readers(Some(pool.clone())).await;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();
    // Prepare the actual SQL before taking the lock, so the paused response
    // belongs to execution and cannot be a statement-description round trip.
    sqlx::query(include_str!("../ranked_profiles.sql"))
        .bind(Vec::<String>::new())
        .fetch_all(&pool)
        .await
        .unwrap();
    pool.set_connect_options((*target).clone());
    let mut lock = observer.begin().await.unwrap();
    sqlx::query("LOCK TABLE content.active_pointers IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let ids = ["first".into()];
    let request = ranked_profiles(&state, Caller::Creators, "mirror", &ids);
    tokio::pin!(request);
    assert!(futures::poll!(&mut request).is_pending());
    wait_for_locked_profile(&mut lock).await;
    pause.send_replace(true);
    lock.rollback().await.unwrap();
    tokio::time::timeout(DIRECTORY_WAIT, observed)
        .await
        .unwrap()
        .unwrap();
    let idle: bool = sqlx::query_scalar("SELECT state='idle in transaction' AND query LIKE '%ens_subdomain%' FROM pg_stat_activity WHERE pid=$1")
        .bind(pid).fetch_one(&observer).await.unwrap();
    assert!(
        idle,
        "the server completed the SELECT; its reply is still on the relay"
    );
    assert_eq!(request.await, None);
    assert_eq!(
        ranked_profiles(&state, Caller::Creators, "mirror", &["other".into()]).await,
        Some(HashMap::new())
    );
    let next_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(pid, next_pid);
    assert!(
        state
            .readers
            .ranked_profiles
            .get_fresh(&("mirror".into(), ids.to_vec()))
            .is_none()
    );
    relay.abort();
    let _ = relay.await;
}

/// A failed seek is counted by its error's type, never its text: a statement
/// timeout is the query's deadline, and each wait names its own phase.
#[tokio::test]
async fn a_seek_failure_is_classified_by_its_type() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL statement_timeout = '1ms'")
        .execute(&mut *tx)
        .await
        .unwrap();
    let statement_timeout = sqlx::query("SELECT pg_sleep(1)")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    let elapsed = tokio::time::timeout(Duration::ZERO, std::future::pending::<()>())
        .await
        .unwrap_err();
    let reasons = [
        anyhow::Error::from(statement_timeout),
        SeekDeadline(Phase::ReaderWait).into(),
        SeekDeadline(Phase::Pool).into(),
        SeekDeadline(Phase::Query).into(),
        SourcesChanged.into(),
        sqlx::Error::PoolClosed.into(),
        // Every wait of the seek names its phase: a bare expiry is a defect.
        elapsed.into(),
    ]
    .map(|error| SeekFailure::of(error).reason());
    assert_eq!(
        reasons,
        [
            "query",
            "reader_wait",
            "pool",
            "query",
            "sources_changed",
            "error",
            "error"
        ]
    );
}

/// A seek that can't get the node's profile reader in time fails as
/// `reader_wait`: the contention a reader of the feeds' own would remove.
#[tokio::test]
async fn ranked_profiles_count_a_held_reader_as_reader_wait() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let held = state.readers.ranked_profile_reader.lock().await;
    assert!(
        ranked_profiles(&state, Caller::Unified, "mirror", &["missing".to_string()])
            .await
            .is_none()
    );
    drop(held);
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="unified",reason="reader_wait"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="unified",answer="none"} 1"#,
        ],
    );
}

/// A seek that holds the reader but gets no pool connection in time fails as
/// `pool`, not as the reader's wait or the query's.
#[tokio::test]
async fn ranked_profiles_count_an_exhausted_pool_as_pool() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(pool.clone())).await;
    admit_mirror_profiles(&pool).await;
    let only = pool.acquire().await.unwrap();
    assert!(
        ranked_profiles(&state, Caller::Trending, "mirror", &["missing".to_string()])
            .await
            .is_none()
    );
    drop(only);
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="trending",reason="pool"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="trending",answer="none"} 1"#,
        ],
    );
}

/// A pool that gives up before the seek's deadline (its own acquire timeout)
/// fails the seek as `pool` too.
#[tokio::test]
async fn ranked_profiles_count_a_pool_timeout_as_pool() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    admit_mirror_profiles(&pool).await;
    let short = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_millis(100))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let recorder = profile_series();
    let series = recorder.handle();
    let _recording = dcl_metrics::set_default_local_recorder(&recorder);
    let state = state_with_empty_readers(Some(short.clone())).await;
    let only = short.acquire().await.unwrap();
    let started = tokio::time::Instant::now();
    assert!(
        ranked_profiles(&state, Caller::Creators, "mirror", &["missing".to_string()])
            .await
            .is_none()
    );
    assert!(
        started.elapsed() < DIRECTORY_WAIT,
        "the pool, not the seek's deadline, gave up"
    );
    drop(only);
    assert_rendered(
        &series,
        &[
            r#"catalyst_shop_ranked_profile_seek_failures_total{caller="creators",reason="pool"} 1"#,
            r#"catalyst_shop_ranked_profiles_total{caller="creators",answer="none"} 1"#,
        ],
    );
}
