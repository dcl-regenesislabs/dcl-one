//! A `begin()` cancelled after its BEGIN reached the server, but before the
//! reply was read, must not leave that backend inside a transaction for the
//! next borrower. sqlx 0.9.0 did: its transaction manager counted the
//! transaction only once the reply arrived, so the cancelled future queued no
//! ROLLBACK, the pool's ping on release succeeded, and the next borrower's
//! autocommit statements ran inside the stray transaction until a later
//! COMMIT, ROLLBACK or the idle-in-transaction timeout ended it.
//!
//! A relay between the pool and the server holds BEGIN's ReadyForQuery, so the
//! cancellation lands in that window on every run. The configured DSN is only
//! used to reach the server; nothing is written.
#![allow(clippy::unwrap_used, reason = "test support")]

use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use catalyst_db::{PoolSettings, connect_pool};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// How long the test waits for any one step before it fails.
const STEP: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Every server message is passed on.
    Open,
    /// The next ReadyForQuery that reports an open transaction is held.
    Armed,
    /// That message and everything after it are held.
    Held,
    /// What was held is passed on, and nothing more is held.
    Released,
}

trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

/// Where the configured server listens.
enum Server {
    Socket(PathBuf),
    Tcp(String, u16),
}

impl Server {
    /// The address sqlx itself connects to: the socket when there is one, else
    /// `hostaddr` when it is set, else the host.
    fn of(options: &PgConnectOptions, hostaddr: Option<IpAddr>) -> Self {
        let port = options.get_port();
        let host = options.get_host();
        let dir = options
            .get_socket()
            .cloned()
            .or_else(|| host.starts_with('/').then(|| PathBuf::from(host)));
        match (dir, hostaddr) {
            (Some(dir), _) => Self::Socket(dir.join(format!(".s.PGSQL.{port}"))),
            (None, Some(addr)) => Self::Tcp(addr.to_string(), port),
            // `get_host()` keeps an IPv6 literal's brackets, which name no
            // address to `TcpStream::connect`.
            (None, None) => {
                let host = host
                    .strip_prefix('[')
                    .and_then(|inner| inner.strip_suffix(']'))
                    .unwrap_or(host);
                Self::Tcp(host.to_owned(), port)
            }
        }
    }

    async fn connect(&self) -> Box<dyn Duplex> {
        match self {
            #[cfg(unix)]
            Self::Socket(path) => Box::new(tokio::net::UnixStream::connect(path).await.unwrap()),
            #[cfg(not(unix))]
            Self::Socket(_) => panic!("a Unix socket test database needs a Unix host"),
            Self::Tcp(host, port) => {
                Box::new(TcpStream::connect((host.as_str(), *port)).await.unwrap())
            }
        }
    }
}

/// A TCP relay to the server that can hold the server's messages.
struct HoldingRelay {
    port: u16,
    phase: Arc<watch::Sender<Phase>>,
    accept: tokio::task::JoinHandle<()>,
}

impl HoldingRelay {
    async fn start(server: Server) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let phase = Arc::new(watch::channel(Phase::Open).0);
        let accept = tokio::spawn({
            let phase = Arc::clone(&phase);
            async move {
                while let Ok((client, _)) = listener.accept().await {
                    let upstream = server.connect().await;
                    tokio::spawn(relay(client, upstream, Arc::clone(&phase)));
                }
            }
        });
        Self {
            port,
            phase,
            accept,
        }
    }

    fn arm(&self) {
        self.phase.send_replace(Phase::Armed);
    }

    async fn held(&self) {
        let mut phase = self.phase.subscribe();
        tokio::time::timeout(STEP, phase.wait_for(|phase| *phase == Phase::Held))
            .await
            .expect("no ReadyForQuery with an open transaction ('Z', status 'T') reached the relay")
            .unwrap();
    }

    fn release(&self) {
        self.phase.send_replace(Phase::Released);
    }
}

impl Drop for HoldingRelay {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// Passes the client's bytes on as they come and the server's whole messages,
/// holding the server's from the armed ReadyForQuery until released.
async fn relay(client: TcpStream, server: Box<dyn Duplex>, phase: Arc<watch::Sender<Phase>>) {
    let (mut from_client, mut to_client) = client.into_split();
    let (mut from_server, mut to_server) = tokio::io::split(server);
    let upward = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut from_client, &mut to_server).await;
        let _ = to_server.shutdown().await;
    });
    let mut released = phase.subscribe();
    let mut pending = Vec::new();
    let mut chunk = vec![0_u8; 16 * 1024];
    let mut holding = false;
    loop {
        if !holding {
            let mut sendable = 0;
            while let Some(len) = message_len(&pending[sendable..]) {
                let message = &pending[sendable..sendable + len];
                // ReadyForQuery is 'Z', a length of 5, then the transaction status.
                let in_transaction = message[0] == b'Z' && message.get(5) == Some(&b'T');
                if in_transaction
                    && phase.send_if_modified(|phase| {
                        let armed = *phase == Phase::Armed;
                        if armed {
                            *phase = Phase::Held;
                        }
                        armed
                    })
                {
                    holding = true;
                    break;
                }
                sendable += len;
            }
            if to_client.write_all(&pending[..sendable]).await.is_err() {
                break;
            }
            pending.drain(..sendable);
        }
        tokio::select! {
            read = from_server.read(&mut chunk) => match read {
                Ok(0) | Err(_) => break,
                Ok(n) => pending.extend_from_slice(&chunk[..n]),
            },
            _ = released.wait_for(|phase| *phase == Phase::Released), if holding => holding = false,
        }
    }
    let _ = to_client.write_all(&pending).await;
    let _ = to_client.shutdown().await;
    upward.abort();
}

/// The length of the first whole backend message in `bytes`: a type byte, then
/// a big-endian length that counts itself.
fn message_len(bytes: &[u8]) -> Option<usize> {
    let header: [u8; 4] = bytes.get(1..5)?.try_into().ok()?;
    let len = 1 + usize::try_from(u32::from_be_bytes(header)).ok()?;
    (bytes.len() >= len).then_some(len)
}

/// The address sqlx connects to in place of the host, if any: the URL's last
/// `hostaddr`, else `PGHOSTADDR`, read the way sqlx reads them. sqlx 0.9.1 has
/// no getter for it.
fn hostaddr(url: &url::Url) -> Option<IpAddr> {
    url.query_pairs()
        .filter(|(key, _)| key == "hostaddr")
        .last()
        .map(|(_, value)| value.parse().unwrap())
        .or_else(|| {
            std::env::var("PGHOSTADDR")
                .ok()
                .and_then(|value| value.parse().ok())
        })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_begin_cancelled_mid_round_trip_leaves_no_transaction_behind() {
    let url = match std::env::var("CATALYST_TEST_DATABASE_URL") {
        Ok(url) => url,
        Err(_) if std::env::var_os("GITHUB_ACTIONS").is_some() => {
            panic!("the cancelled begin test requires CATALYST_TEST_DATABASE_URL in CI")
        }
        Err(_) => return,
    };
    let options: PgConnectOptions = url.parse().unwrap();
    let observer = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(options.clone().database("postgres"))
        .await
        .unwrap();
    let mut through = url::Url::parse(&url).unwrap();
    let relay = HoldingRelay::start(Server::of(&options, hostaddr(&through))).await;

    // The node's own pool, with one connection, reached through the relay.
    through.set_host(Some("127.0.0.1")).unwrap();
    through.set_port(Some(relay.port)).unwrap();
    through.set_path("/postgres");
    // The relay speaks plain TCP on 127.0.0.1. `hostaddr` is pinned to it, so a
    // PGHOSTADDR in the environment cannot send the pool past the relay. Every
    // other connection parameter stays.
    let kept: Vec<(String, String)> = through
        .query_pairs()
        .filter(|(key, _)| !matches!(&**key, "host" | "hostaddr" | "port" | "dbname" | "sslmode"))
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    through
        .query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair("hostaddr", "127.0.0.1")
        .append_pair("sslmode", "disable");
    let settings = PoolSettings {
        max_connections: 1,
        ..PoolSettings::default()
    };
    let pool = connect_pool(through.as_str(), &settings).await.unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&pool)
        .await
        .unwrap();

    // BEGIN reaches the server and its reply is held, so the cancellation
    // lands while `begin()` waits for it.
    relay.arm();
    let begin = tokio::spawn({
        let pool = pool.clone();
        async move { pool.begin().await.map(drop) }
    });
    relay.held().await;
    begin.abort();
    assert!(begin.await.unwrap_err().is_cancelled());
    relay.release();

    // The next borrower gets the same backend, and its statement commits on
    // its own: no transaction stays open and no transaction id stays held.
    let mut next = tokio::time::timeout(STEP, pool.acquire())
        .await
        .expect("the cancelled begin's connection never came back to the pool")
        .unwrap();
    let (next_pid, _): (i32, i64) = sqlx::query_as("SELECT pg_backend_pid(), txid_current()")
        .fetch_one(&mut *next)
        .await
        .unwrap();
    assert_eq!(
        next_pid, pid,
        "the one-connection pool handed out another backend"
    );
    let (state, xid_held): (Option<String>, bool) = sqlx::query_as(
        "SELECT state, backend_xid IS NOT NULL FROM pg_stat_activity WHERE pid = $1",
    )
    .bind(pid)
    .fetch_one(&observer)
    .await
    .unwrap();
    assert_eq!(
        state.as_deref(),
        Some("idle"),
        "the next borrower ran inside the cancelled BEGIN's transaction"
    );
    assert!(
        !xid_held,
        "the next borrower's txid_current() is still held by an open transaction"
    );

    drop(next);
    pool.close().await;
    observer.close().await;
}
