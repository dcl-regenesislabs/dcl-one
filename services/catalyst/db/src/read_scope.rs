//! The read scope: the request a task is serving, so that the pool bounds
//! every statement a read route runs, on every connection the route takes.
//!
//! A read route's layer runs its handler inside [`scope`]. Each connection
//! the pool hands a task inside a scope first gets two session settings:
//! - `statement_timeout`, set to [`ReadScope::bound`]: at most
//!   [`STATEMENT_BOUND`], less when less of the request's time is left, and
//!   never under [`BOUND_FLOOR`];
//! - `application_name`, set to `read <route>` ([`APPLICATION_PREFIX`]).
//!
//! An idle connection gets them in `before_acquire` and a new one in
//! `after_connect` ([`crate::connect_pool`]). Outside a scope,
//! `before_acquire` resets both, so jobs and writers run with the values the
//! pool connected with. Transaction-local bounds (`set_config(…, true)`,
//! `SET LOCAL`) still apply on top: Postgres prefers them, shorter or longer.
//!
//! A cancelled statement (SQLSTATE 57014) that a scoped request sees is
//! counted once per request ([`observe`]), under the statement [`named`] it
//! (else [`UNNAMED`]), with one warn line. A read whose failure other
//! requests may share runs in [`cut_during`], which keeps the first cut met
//! inside it; a request answered with such a read's failure is counted the
//! same way ([`count_shared_cut`]), under that cut's statement and
//! `reason="shared"`.
//!
//! What keeps it sound:
//! - a session-level `SET` only on a connection taken out of the pool
//!   (`detach`); the hooks reset only `statement_timeout` and
//!   `application_name`;
//! - never `Pool::try_acquire`: it skips `before_acquire` (clippy.toml
//!   refuses it);
//! - a connection detached inside a scope keeps that scope's bound for life;
//! - a task spawned on a read path goes through [`spawn`], or it runs at the
//!   pool's own bound.
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dcl_metrics::{CounterFamily, Descriptor};
use sqlx::PgConnection;

/// The longest any statement of a read route may run.
pub const STATEMENT_BOUND: Duration = Duration::from_secs(10);
/// The shortest bound the pool sets. Near the request's end the time left
/// approaches zero; under this floor the hook's own statement could be
/// cancelled, which closes the connection for nothing.
pub const BOUND_FLOOR: Duration = Duration::from_millis(100);
/// `application_name`'s prefix on a scoped connection. It marks the request
/// scope, not read-only work: a read route may write through a read-through
/// component, so it never tells writers apart.
pub const APPLICATION_PREFIX: &str = "read ";
/// Postgres keeps `NAMEDATALEN - 1` bytes of `application_name`.
const APPLICATION_NAME_MAX: usize = 63;
/// The statement label of a cut no [`named`] statement observed.
pub const UNNAMED: &str = "unnamed";
/// The `reason` label of a cut: the statement ran past its bound (or was
/// cancelled by the server for another reason; SQLSTATE 57014 covers both).
const STATEMENT_BOUND_REASON: &str = "statement_bound";
/// The `reason` label of a request that ran no cut statement itself: it
/// waited on a read another request led, and a cut ended that read
/// ([`count_shared_cut`]).
const SHARED_REASON: &str = "shared";
/// SQLSTATE `query_canceled`.
const QUERY_CANCELED: &str = "57014";

const CUTS: CounterFamily<3> = CounterFamily::new(
    "dcl_read_statements_cancelled_total",
    "Read requests with at least one statement cancelled (SQLSTATE 57014), by route, by the first cancelled statement and by reason.",
    None,
    &["route", "statement", "reason"],
);
const REQUESTS: CounterFamily<1> = CounterFamily::new(
    "dcl_read_requests_total",
    "Requests served inside a read scope, by route.",
    None,
    &["route"],
);

pub const FAMILIES: &[Descriptor] = &[CUTS.descriptor, REQUESTS.descriptor];

tokio::task_local! {
    static SCOPE: ReadScope;
    static STATEMENT: &'static str;
    /// The innermost [`cut_during`] read the task is running: the statement
    /// of the first cut met inside it.
    static READ_CUT: ReadCut;
}

type ReadCut = Arc<OnceLock<&'static str>>;

/// One read request: its route, its id for log lines and its deadline.
#[derive(Clone, Debug)]
pub struct ReadScope(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    route: Arc<str>,
    request_id: Arc<str>,
    started: Instant,
    deadline: Option<Instant>,
    /// The statement the request's first cut was counted under: set once,
    /// so it is also the once-per-request dedupe.
    first_cut: OnceLock<&'static str>,
    last_bound_ms: AtomicU64,
}

impl ReadScope {
    /// A request on `route` (its matched template: a bounded set), named
    /// `request_id` in log lines, that the node answers within `timeout`.
    /// Without a timeout the bound stays [`STATEMENT_BOUND`].
    pub fn new(
        route: impl Into<Arc<str>>,
        request_id: impl Into<Arc<str>>,
        timeout: Option<Duration>,
    ) -> Self {
        let started = Instant::now();
        Self(Arc::new(Inner {
            route: route.into(),
            request_id: request_id.into(),
            started,
            deadline: timeout.and_then(|t| started.checked_add(t)),
            first_cut: OnceLock::new(),
            last_bound_ms: AtomicU64::new(0),
        }))
    }

    pub fn route(&self) -> &str {
        &self.0.route
    }

    pub fn request_id(&self) -> &str {
        &self.0.request_id
    }

    /// The session bound for a statement that starts now.
    pub fn bound(&self) -> Duration {
        bound_at(self.0.deadline, Instant::now())
    }

    /// Whether a statement of this request was cancelled.
    pub fn cut(&self) -> bool {
        self.0.first_cut.get().is_some()
    }

    fn application_name(&self) -> String {
        let mut name = format!("{APPLICATION_PREFIX}{}", self.0.route);
        if name.len() > APPLICATION_NAME_MAX {
            let mut end = APPLICATION_NAME_MAX;
            while !name.is_char_boundary(end) {
                end -= 1;
            }
            name.truncate(end);
        }
        name
    }

    /// Counts the request's first cut, under `statement`; later cuts of the
    /// same request are not counted again. The innermost [`cut_during`] read
    /// learns of every cut, counted or not.
    fn record_cut(&self, statement: &'static str) {
        mark_read_cut(statement);
        if self.0.first_cut.set(statement).is_err() {
            return;
        }
        self.count(statement, STATEMENT_BOUND_REASON);
        tracing::warn!(
            route = %self.0.route,
            statement,
            reason = STATEMENT_BOUND_REASON,
            elapsed_ms = millis(self.0.started.elapsed()),
            bound_ms = self.0.last_bound_ms.load(Ordering::Relaxed),
            request_id = %self.0.request_id,
            "read statement cancelled"
        );
    }

    /// [`Self::record_cut`] for a cut another request's read met
    /// ([`count_shared_cut`]), with the same once-per-request dedupe: the
    /// innermost [`cut_during`] read met it too.
    fn record_shared_cut(&self, cut: &SharedCut) {
        mark_read_cut(cut.statement);
        if self.0.first_cut.set(cut.statement).is_err() {
            return;
        }
        self.count(cut.statement, SHARED_REASON);
        tracing::warn!(
            route = %self.0.route,
            statement = cut.statement,
            reason = SHARED_REASON,
            elapsed_ms = millis(self.0.started.elapsed()),
            request_id = %self.0.request_id,
            shared_from = %cut.from,
            "read statement cancelled"
        );
    }

    fn count(&self, statement: &'static str, reason: &'static str) {
        CUTS.handle_owned([
            self.0.route.to_string().into(),
            statement.into(),
            reason.into(),
        ])
        .increment(1);
    }
}

/// A read's cut, as the requests that waited on that read receive it: the
/// statement of the first cut the read met ([`cut_during`]), and the id of
/// the request that led it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedCut {
    statement: &'static str,
    from: Arc<str>,
}

impl SharedCut {
    pub fn statement(&self) -> &'static str {
        self.statement
    }

    /// The id of the request whose read was cut.
    pub fn from(&self) -> &str {
        &self.from
    }
}

/// Runs `read`, a read whose failure the requests waiting on it may share,
/// and returns its output with the first cut met inside it: a statement of
/// it cancelled ([`observe`], [`count_cut`]), or a shared read it waited on
/// that met one ([`count_shared_cut`]). That cut is `read`'s even when the
/// request had been counted for an earlier one. A cut the request met
/// before `read`, or beside it (a sibling future of a `join!`), is not.
/// A cut met inside a nested [`cut_during`] read is the enclosing read's
/// too, and a task [`spawn`]ed inside `read` reports to it. A nested read
/// hands its cut on only when it returns: a task spawned in it that outlives
/// it (its handle dropped) and is cut afterwards reports to the nested read
/// alone. The request still counts that cut, but the enclosing read never
/// learns of it, so that read's waiters are neither counted for it nor
/// answer the bound's 503 for it.
///
/// Cuts are recorded only inside a read scope, so outside one (a job
/// warming a memo) this answers `None`.
pub async fn cut_during<T>(read: impl Future<Output = T>) -> (T, Option<SharedCut>) {
    let sink = ReadCut::default();
    let out = READ_CUT.scope(sink.clone(), read).await;
    let statement = sink.get().copied();
    if let Some(statement) = statement {
        mark_read_cut(statement);
    }
    let cut = statement
        .zip(current())
        .map(|(statement, scope)| SharedCut {
            statement,
            from: scope.0.request_id.clone(),
        });
    (out, cut)
}

/// Keeps `statement` as the innermost [`cut_during`] read's cut, unless it
/// already met one.
fn mark_read_cut(statement: &'static str) {
    let _ = READ_CUT.try_with(|sink| sink.set(statement));
}

/// Counts, for the current request, `cut`: it waited on a read another
/// request led, and that read failed after meeting a cut ([`cut_during`]).
/// The request is then cut ([`ReadScope::cut`]), so its route answers the
/// statement bound's 503, and it is counted once (a cut of its own, before
/// or after, is not counted again) under that cut's statement and
/// `reason="shared"`, with a warn line naming the leading request
/// (`shared_from`). Outside a read scope, nothing.
pub fn count_shared_cut(cut: &SharedCut) {
    if let Some(scope) = current() {
        scope.record_shared_cut(cut);
    }
}

/// `min(STATEMENT_BOUND, time left)`, never under [`BOUND_FLOOR`].
fn bound_at(deadline: Option<Instant>, now: Instant) -> Duration {
    deadline
        .map_or(STATEMENT_BOUND, |deadline| {
            deadline.saturating_duration_since(now)
        })
        .clamp(BOUND_FLOOR, STATEMENT_BOUND)
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Runs `fut`, a read request's handler, inside `scope`.
pub async fn scope<F: Future>(scope: ReadScope, fut: F) -> F::Output {
    REQUESTS
        .handle_owned([scope.0.route.to_string().into()])
        .increment(1);
    SCOPE.scope(scope, fut).await
}

/// The scope of the read request this task serves, if any.
pub fn current() -> Option<ReadScope> {
    SCOPE.try_with(ReadScope::clone).ok()
}

/// The bound a statement that starts now runs under: the scope's
/// ([`ReadScope::bound`]), else [`STATEMENT_BOUND`]. A transaction-local
/// bound set from it never lengthens the scope's.
pub fn statement_bound() -> Duration {
    current().map_or(STATEMENT_BOUND, |scope| scope.bound())
}

/// Whether Postgres cancelled the statement (SQLSTATE 57014): its bound ran
/// out, or a server-side cancel. A pure predicate: it counts nothing.
pub fn is_cancelled(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .and_then(|d| d.code())
        .is_some_and(|code| code == QUERY_CANCELED)
}

/// [`is_cancelled`], counting the cut for the scoped request (once per
/// request) under the statement [`named`] around this call, else
/// [`UNNAMED`]. For the points that turn a database error into an answer.
pub fn observe(e: &sqlx::Error) -> bool {
    let cancelled = is_cancelled(e);
    if cancelled {
        count_cut();
    }
    cancelled
}

/// Counts a cut the caller saw without a database error, as [`observe`]
/// does: a client-side deadline that fired at the instant the statement's
/// own bound was set to end it.
pub fn count_cut() {
    if let Ok(scope) = SCOPE.try_with(ReadScope::clone) {
        scope.record_cut(STATEMENT.try_with(|s| *s).unwrap_or(UNNAMED));
    }
}

/// [`count_cut`] under `statement`, as if a statement [`named`] so had been
/// cancelled: a cut without a database, for tests.
#[cfg(any(test, feature = "test-support"))]
pub fn count_cut_as(statement: &'static str) {
    if let Some(scope) = current() {
        scope.record_cut(statement);
    }
}

/// Runs `read` as the statement `statement`: a cut it returns is counted
/// under that name before any caller maps the error.
pub async fn named<T>(
    statement: &'static str,
    read: impl Future<Output = sqlx::Result<T>>,
) -> sqlx::Result<T> {
    STATEMENT
        .scope(statement, async move {
            let out = read.await;
            if let Err(e) = &out {
                observe(e);
            }
            out
        })
        .await
}

/// `tokio::spawn`, carrying the read scope (and the statement name) into
/// the task, so its connections are bounded as the request's, and the
/// [`cut_during`] read it runs in, so a cut the task meets is that read's.
pub fn spawn<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let scope = current();
    let statement = STATEMENT.try_with(|s| *s).ok();
    let read_cut = READ_CUT.try_with(ReadCut::clone).ok();
    tokio::spawn(async move {
        let Some(scope) = scope else {
            return fut.await;
        };
        let fut = async move {
            match read_cut {
                Some(read_cut) => READ_CUT.scope(read_cut, fut).await,
                None => fut.await,
            }
        };
        match statement {
            Some(statement) => SCOPE.scope(scope, STATEMENT.scope(statement, fut)).await,
            None => SCOPE.scope(scope, fut).await,
        }
    })
}

/// The pool hooks' work on a connection about to be handed out: inside a
/// scope, the scope's bound and `application_name`; outside one, both
/// reset to the values the pool connected with. A `fresh` connection
/// (`after_connect`) already has those, so it is left alone outside a scope.
pub(crate) async fn prepare(conn: &mut PgConnection, fresh: bool) -> sqlx::Result<()> {
    match current() {
        Some(scope) => {
            let bound = millis(scope.bound());
            scope.0.last_bound_ms.store(bound, Ordering::Relaxed);
            sqlx::query(
                "SELECT set_config('statement_timeout', $1, false), \
                 set_config('application_name', $2, false)",
            )
            .bind(format!("{bound}ms"))
            .bind(scope.application_name())
            .execute(&mut *conn)
            .await?;
        }
        None if fresh => {}
        None => {
            sqlx::raw_sql("RESET statement_timeout; RESET application_name")
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_logs::capture;

    #[test]
    fn the_bound_is_the_time_left_capped_and_floored() {
        let now = Instant::now();
        assert_eq!(bound_at(None, now), STATEMENT_BOUND);
        assert_eq!(
            bound_at(Some(now + Duration::from_secs(60)), now),
            STATEMENT_BOUND
        );
        assert_eq!(
            bound_at(Some(now + Duration::from_millis(2_500)), now),
            Duration::from_millis(2_500)
        );
        assert_eq!(
            bound_at(Some(now + Duration::from_millis(20)), now),
            BOUND_FLOOR
        );
        assert_eq!(
            bound_at(Some(now), now + Duration::from_secs(1)),
            BOUND_FLOOR
        );
    }

    #[test]
    fn application_name_keeps_every_route_template_whole() {
        let longest = "/lambdas/third-party-integrations/managers/{address}";
        let scope = ReadScope::new(longest, "r", None);
        assert_eq!(scope.application_name(), format!("read {longest}"));
        let long = "/".repeat(80);
        let scope = ReadScope::new(long.as_str(), "r", None);
        assert_eq!(scope.application_name().len(), APPLICATION_NAME_MAX);
    }

    /// The session's `statement_timeout` in ms, `application_name` and
    /// backend pid.
    async fn session(conn: &mut PgConnection) -> (f64, String, i32) {
        sqlx::query_as(
            "SELECT (EXTRACT(EPOCH FROM current_setting('statement_timeout')::interval) * 1000)::float8, \
                    current_setting('application_name'), pg_backend_pid()",
        )
        .fetch_one(conn)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_scoped_acquire_is_bounded_and_the_next_unscoped_one_is_reset() {
        let Some(pool) = crate::scratch::pool(1).await else {
            return;
        };
        let (pool_bound, pool_name, pid) = session(&mut pool.acquire().await.unwrap()).await;
        assert_eq!(pool_bound, 60_000.0, "the pool's own bound");
        // A component's clone of the pool shares the hooks.
        let component = pool.clone();
        let read = ReadScope::new("/test/bounded", "t1", Some(Duration::from_secs(3)));
        let (bound, name, same) = scope(read, async move {
            session(&mut component.acquire().await.unwrap()).await
        })
        .await;
        assert_eq!(same, pid, "the idle connection, through before_acquire");
        assert!((2_800.0..=3_000.0).contains(&bound), "{bound}");
        assert_eq!(name, "read /test/bounded");
        let (after, name, same) = session(&mut pool.acquire().await.unwrap()).await;
        assert_eq!(same, pid);
        assert_eq!(
            (after, name),
            (pool_bound, pool_name),
            "outside a scope the connection is back at the pool's values"
        );
    }

    #[tokio::test]
    async fn a_connection_opened_inside_a_scope_is_bounded() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let mut held = pool.acquire().await.unwrap();
        let (_, _, held_pid) = session(&mut held).await;
        let read = ReadScope::new("/test/fresh", "t2", Some(Duration::from_secs(2)));
        let (bound, name, pid) = scope(read, async {
            session(&mut pool.acquire().await.unwrap()).await
        })
        .await;
        assert_ne!(pid, held_pid, "a new connection, through after_connect");
        assert!((1_800.0..=2_000.0).contains(&bound), "{bound}");
        assert_eq!(name, "read /test/fresh");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_statement_past_the_bound_is_cancelled_and_its_request_counted_once() {
        let Some(pool) = crate::scratch::pool(1).await else {
            return;
        };
        let recorder = dcl_metrics::Registry::new(&[FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder();
        let metrics = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (logs, _capture) = capture();

        let read = ReadScope::new("/test/cut", "req-1", Some(Duration::from_millis(300)));
        let request = read.clone();
        scope(read, async {
            let e = named(
                "test.sleep",
                sqlx::query("SELECT pg_sleep(5)").execute(&pool),
            )
            .await
            .unwrap_err();
            assert!(is_cancelled(&e), "{e}");
            assert!(observe(&e), "a mapping point still sees the cut");
            let again = sqlx::query("SELECT pg_sleep(5)")
                .execute(&pool)
                .await
                .unwrap_err();
            assert!(observe(&again), "past the deadline the floor still cuts");
        })
        .await;
        assert!(request.cut());
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL statement_timeout = '50ms'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let unscoped = sqlx::query("SELECT pg_sleep(5)")
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert!(observe(&unscoped), "a cut outside a scope is still a cut");

        let rendered = metrics.render();
        let mut lines: Vec<_> = rendered
            .lines()
            .filter(|l| l.starts_with("dcl_read_"))
            .collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [
                r#"dcl_read_requests_total{route="/test/cut"} 1"#,
                r#"dcl_read_statements_cancelled_total{route="/test/cut",statement="test.sleep",reason="statement_bound"} 1"#,
            ],
            "{rendered}"
        );
        let text = logs.text();
        let warnings: Vec<_> = text
            .lines()
            .filter(|l| l.contains("read statement cancelled"))
            .collect();
        assert_eq!(warnings.len(), 1, "{text}");
        for field in [
            "route=/test/cut",
            "statement=\"test.sleep\"",
            "reason=\"statement_bound\"",
            "elapsed_ms=",
            "bound_ms=",
            "request_id=req-1",
        ] {
            assert!(warnings[0].contains(field), "{field}: {text}");
        }
    }

    /// A [`cut_during`] read keeps the first cut met inside it, and only
    /// those: not a cut the request met before it or beside it (a sibling
    /// in a `join!`), even one met while the read was in flight. A cut met
    /// inside it is its own even when the request was counted for an earlier
    /// one; a nested read's cut and a spawned task's are the enclosing
    /// read's; outside a read scope no cut is recorded at all.
    #[tokio::test(flavor = "current_thread")]
    async fn a_read_keeps_the_cuts_met_inside_it_and_only_those() {
        let recorder = dcl_metrics::Registry::new(&[FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder();
        let metrics = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let request = |id: &'static str| ReadScope::new("/test/read", id, None);
        let statement = |cut: Option<SharedCut>| cut.map(|cut| cut.statement());

        let before = scope(request("before"), async {
            count_cut_as("test.before");
            statement(cut_during(async {}).await.1)
        });
        assert_eq!(before.await, None, "a cut before the read");

        let inside = scope(request("inside"), async {
            count_cut_as("test.before");
            let ((), cut) = cut_during(async { count_cut_as("test.read") }).await;
            cut.map(|cut| (cut.statement(), cut.from().to_owned()))
        });
        assert_eq!(
            inside.await,
            Some(("test.read", "inside".to_owned())),
            "the read's own cut, after an earlier one was counted"
        );

        let sibling = scope(request("sibling"), async {
            let (open, gate) = tokio::sync::oneshot::channel::<()>();
            let ((_, cut), ()) = tokio::join!(
                cut_during(async {
                    let _ = gate.await;
                }),
                async {
                    count_cut_as("test.sibling");
                    open.send(()).unwrap();
                },
            );
            statement(cut)
        });
        assert_eq!(sibling.await, None, "a sibling's cut while the read ran");

        let nested = scope(request("nested"), async {
            let ((), cut) = cut_during(async {
                let ((), inner) = cut_during(async { count_cut_as("test.inner") }).await;
                assert_eq!(statement(inner), Some("test.inner"));
                count_cut_as("test.outer");
            })
            .await;
            statement(cut)
        });
        assert_eq!(nested.await, Some("test.inner"), "a nested read's cut");

        let spawned = scope(request("spawned"), async {
            let ((), cut) = cut_during(async {
                spawn(async { count_cut_as("test.spawned") }).await.unwrap();
            })
            .await;
            statement(cut)
        });
        assert_eq!(spawned.await, Some("test.spawned"), "a spawned task's cut");

        let ((), outside) = cut_during(async { count_cut_as("test.outside") }).await;
        assert_eq!(statement(outside), None, "no read scope, no cut");

        let rendered = metrics.render();
        let mut lines: Vec<_> = rendered
            .lines()
            .filter(|l| l.starts_with("dcl_read_statements_cancelled_total"))
            .collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [
                r#"dcl_read_statements_cancelled_total{route="/test/read",statement="test.before",reason="statement_bound"} 2"#,
                r#"dcl_read_statements_cancelled_total{route="/test/read",statement="test.inner",reason="statement_bound"} 1"#,
                r#"dcl_read_statements_cancelled_total{route="/test/read",statement="test.sibling",reason="statement_bound"} 1"#,
                r#"dcl_read_statements_cancelled_total{route="/test/read",statement="test.spawned",reason="statement_bound"} 1"#,
            ],
            "each request still counted once, under its first cut: {rendered}"
        );
    }

    /// A read that a cut ended hands its cut to the requests that waited on
    /// it: each is cut and counted once, under its read's statement and
    /// `reason="shared"`, whether its own cut comes after (not counted
    /// again) or before (counted as its own, the shared one not again).
    #[tokio::test(flavor = "current_thread")]
    async fn a_shared_cut_is_counted_once_per_request_whichever_comes_first() {
        let recorder = dcl_metrics::Registry::new(&[FAMILIES])
            .unwrap()
            .builder(dcl_metrics::PrometheusBuilder::new())
            .unwrap()
            .build_recorder();
        let metrics = recorder.handle();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let (logs, _capture) = capture();
        let cut_on = |statement: &'static str| STATEMENT.scope(statement, async { count_cut() });

        let cut = scope(ReadScope::new("/test/lead", "req-lead", None), async {
            assert_eq!(cut_during(async {}).await.1, None, "not cut yet");
            cut_during(cut_on("test.rate"))
                .await
                .1
                .expect("the leader's read met a cut")
        })
        .await;
        assert_eq!((cut.statement(), cut.from()), ("test.rate", "req-lead"));

        let shared_first = ReadScope::new("/test/wait", "req-w1", None);
        scope(shared_first.clone(), async {
            let ((), next) = cut_during(async {
                count_shared_cut(&cut);
                cut_on("test.own").await;
            })
            .await;
            let next = next.expect("a read handed a cut met it");
            assert_eq!((next.statement(), next.from()), ("test.rate", "req-w1"));
        })
        .await;
        assert!(shared_first.cut());
        let own_first = ReadScope::new("/test/wait", "req-w2", None);
        scope(own_first.clone(), async {
            cut_on("test.own").await;
            count_shared_cut(&cut);
        })
        .await;
        assert!(own_first.cut());
        count_shared_cut(&cut);

        let rendered = metrics.render();
        let mut lines: Vec<_> = rendered
            .lines()
            .filter(|l| l.starts_with("dcl_read_"))
            .collect();
        lines.sort_unstable();
        assert_eq!(
            lines,
            [
                r#"dcl_read_requests_total{route="/test/lead"} 1"#,
                r#"dcl_read_requests_total{route="/test/wait"} 2"#,
                r#"dcl_read_statements_cancelled_total{route="/test/lead",statement="test.rate",reason="statement_bound"} 1"#,
                r#"dcl_read_statements_cancelled_total{route="/test/wait",statement="test.own",reason="statement_bound"} 1"#,
                r#"dcl_read_statements_cancelled_total{route="/test/wait",statement="test.rate",reason="shared"} 1"#,
            ],
            "{rendered}"
        );
        let text = logs.text();
        let warnings: Vec<_> = text
            .lines()
            .filter(|l| l.contains("read statement cancelled"))
            .collect();
        assert_eq!(warnings.len(), 3, "{text}");
        let shared: Vec<_> = warnings
            .iter()
            .filter(|l| l.contains("reason=\"shared\""))
            .collect();
        assert_eq!(shared.len(), 1, "{text}");
        for field in [
            "route=/test/wait",
            "statement=\"test.rate\"",
            "elapsed_ms=",
            "request_id=req-w1",
            "shared_from=req-lead",
        ] {
            assert!(shared[0].contains(field), "{field}: {text}");
        }
        assert!(
            !shared[0].contains("bound_ms="),
            "it ran no statement: {text}"
        );
    }

    #[tokio::test]
    async fn a_dropped_read_ends_at_its_bound() {
        let Some(pool) = crate::scratch::pool(2).await else {
            return;
        };
        let Some(observer) = crate::scratch::pool(1).await else {
            return;
        };
        let read = ReadScope::new("/test/dropped", "t3", Some(Duration::from_millis(400)));
        let started = Instant::now();
        let dropped = tokio::time::timeout(
            Duration::from_millis(50),
            scope(read, sqlx::query("SELECT pg_sleep(30)").execute(&pool)),
        )
        .await;
        assert!(dropped.is_err(), "the request was dropped mid-statement");
        let mut seen = false;
        loop {
            let active: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE application_name = 'read /test/dropped' AND state = 'active'",
            )
            .fetch_one(&observer)
            .await
            .unwrap();
            if active == 0 {
                break;
            }
            seen = true;
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "the dropped read outlived its bound"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(seen, "the statement was running when the request dropped");
    }

    #[tokio::test]
    async fn a_spawned_task_keeps_the_scope() {
        let Some(pool) = crate::scratch::pool(1).await else {
            return;
        };
        let read = ReadScope::new("/test/spawned", "t4", Some(Duration::from_secs(4)));
        let (bound, name, _) = scope(read, async move {
            spawn(async move { session(&mut pool.acquire().await.unwrap()).await })
                .await
                .unwrap()
        })
        .await;
        assert!((3_800.0..=4_000.0).contains(&bound), "{bound}");
        assert_eq!(name, "read /test/spawned");
    }

    /// Files under `root` (the catalyst workspace) whose non-test code sets
    /// `statement_timeout` or `application_name` for the session.
    fn session_settings(root: &std::path::Path) -> std::collections::BTreeSet<String> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                if path.is_dir() {
                    if name != "tests" {
                        walk(&path, out);
                    }
                } else if name.ends_with(".rs")
                    && name != "tests.rs"
                    && !name.ends_with("_tests.rs")
                {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        walk(&root.join("src"), &mut files);
        for krate in std::fs::read_dir(root).unwrap().flatten() {
            if krate.path().join("Cargo.toml").is_file() {
                walk(&krate.path().join("src"), &mut files);
            }
        }
        let names = ["statement_timeout", "application_name"];
        let sets_for_session = |text: &str| {
            let text = text.to_lowercase();
            let set = text.match_indices("set ").any(|(at, _)| {
                let word = at == 0 || !text.as_bytes()[at - 1].is_ascii_alphabetic();
                let rest = text[at + 4..].trim_start();
                let rest = rest.strip_prefix("session ").unwrap_or(rest).trim_start();
                word && names.iter().any(|name| rest.starts_with(name))
            });
            let config = text.match_indices("set_config(").any(|(at, call)| {
                let mut depth = 1;
                let args: String = text[at + call.len()..]
                    .chars()
                    .take_while(|c| {
                        depth += match c {
                            '(' => 1,
                            ')' => -1,
                            _ => 0,
                        };
                        depth > 0
                    })
                    .collect();
                names
                    .iter()
                    .any(|name| args.trim_start().starts_with(&format!("'{name}'")))
                    && args
                        .rsplit(',')
                        .next()
                        .is_some_and(|last| last.trim() == "false")
            });
            set || config
        };
        files
            .into_iter()
            .filter_map(|path| {
                let text = std::fs::read_to_string(&path).ok()?;
                // Up to the first inline test module, `#[cfg(test)] mod … {`.
                let code = text
                    .match_indices("\n#[cfg(test)]\nmod ")
                    .find(|(at, marker)| {
                        text[at + marker.len()..]
                            .lines()
                            .next()
                            .is_some_and(|line| line.trim_end().ends_with('{'))
                    })
                    .map_or(text.as_str(), |(at, _)| &text[..at]);
                sets_for_session(code).then(|| {
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
            })
            .collect()
    }

    /// A session-level bound or name on a pooled connection would outlive
    /// the request that set it, or be reset under a job by the next
    /// acquire. These set them only on connections detached from the pool.
    #[test]
    fn only_detached_connections_set_a_session_bound_or_name() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        assert_eq!(
            session_settings(&root),
            [
                // The pool hook itself.
                "db/src/read_scope.rs",
                // `build_concurrently`'s detached connection.
                "db/src/schema_migrate.rs",
                // The job lease's detached connection.
                "jobs/src/lib.rs",
                // A test-only measurement tool on a pool of its own
                // (`PgPoolOptions`, without these hooks).
                "shop/src/market/trade_listing_checks/fixture_routes.rs",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        );
    }
}
