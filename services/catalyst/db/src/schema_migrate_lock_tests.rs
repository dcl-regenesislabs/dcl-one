//! The table locks a run's pending steps take up front ([`lock_up_front`]):
//! DATABASE.md, "Schema migrations". The timing tests wait on `pg_locks`, not
//! on sleeps, before they start the sessions they time.

use super::*;
use std::time::{Duration, Instant};

/// A database with the full layout and the tables `ul.a`, `ul.b`, `ul.x`
/// (with the check `x_c_check`), `ul.t` and `ul.c`, a row each, and the view
/// `ul.v` over `ul.a`.
async fn fixture(tag: &str) -> Option<crate::scratch::OwnedDatabase> {
    let db = crate::scratch::OwnedDatabase::new(tag, crate::scratch::Schema::Full, 8).await?;
    sqlx::raw_sql(
        "CREATE SCHEMA ul; \
         CREATE TABLE ul.a (id int PRIMARY KEY); \
         CREATE TABLE ul.b (id int PRIMARY KEY); \
         CREATE TABLE ul.x (id int PRIMARY KEY, CONSTRAINT x_c_check CHECK (id > 0)); \
         CREATE TABLE ul.t (id int PRIMARY KEY); \
         CREATE TABLE ul.c (id int PRIMARY KEY, t_id int); \
         CREATE VIEW ul.v AS SELECT id FROM ul.a; \
         INSERT INTO ul.a VALUES (1); INSERT INTO ul.b VALUES (1); INSERT INTO ul.x VALUES (1); \
         INSERT INTO ul.t VALUES (1); INSERT INTO ul.c VALUES (1, 1)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    Some(db)
}

/// `migrations` text of the given steps, in order.
fn steps(list: &[(&str, &str)]) -> String {
    list.iter()
        .map(|(name, body)| format!("-- ════ step {name} ════\n\n{body}\n"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The run of `migrations` against the full layout, in a task of its own.
fn spawn_migrate(
    pool: &PgPool,
    migrations: String,
) -> tokio::task::JoinHandle<Result<Migrated, MigrateError>> {
    let pool = pool.clone();
    tokio::spawn(async move { migrate(&pool, crate::SCHEMA_SQL, &migrations).await })
}

/// An open transaction that ran `sql` (a read, or a `LOCK TABLE`), so it
/// holds that lock until it ends; the pool's idle timeout never ends it.
async fn holding(pool: &PgPool, sql: &str) -> (sqlx::Transaction<'static, sqlx::Postgres>, i32) {
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL idle_in_transaction_session_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *tx)
        .await
        .unwrap();
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    (tx, pid)
}

/// Runs `sql` in a transaction of its own that waits at most `lock_ms` for a
/// lock: how long it took, or its SQLSTATE.
async fn timed(pool: &PgPool, sql: &str, lock_ms: u64) -> Result<Duration, String> {
    let started = Instant::now();
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SET LOCAL lock_timeout = '{lock_ms}ms'"
    )))
    .execute(&mut *tx)
    .await
    .unwrap();
    match sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()))
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {
            tx.commit().await.unwrap();
            Ok(started.elapsed())
        }
        Err(e) => Err(sqlstate(&e).unwrap_or_else(|| e.to_string())),
    }
}

/// Whether `sql`, one boolean, is true now.
async fn holds(pool: &PgPool, sql: &str) -> bool {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_owned()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Polls until `sql`, one boolean, is true: at most 30 s.
async fn wait_for(pool: &PgPool, sql: &str, what: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while !holds(pool, sql).await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("never seen: {what}"));
}

/// A session waits for `waited` in `mode` while holding a granted lock on
/// `held`.
fn waits_holding(waited: &str, mode: &str, held: &str) -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM pg_locks w JOIN pg_locks g ON g.pid = w.pid \
         WHERE w.locktype = 'relation' AND w.relation = '{waited}'::regclass AND NOT w.granted \
           AND w.mode = '{mode}' AND g.relation = '{held}'::regclass AND g.granted)"
    )
}

/// A session waits for `waited` in `mode` and holds no lock on `other`.
fn waits_without(waited: &str, mode: &str, other: &str) -> String {
    format!(
        "SELECT EXISTS (SELECT 1 FROM pg_locks w \
         WHERE w.locktype = 'relation' AND w.relation = '{waited}'::regclass AND NOT w.granted \
           AND w.mode = '{mode}' \
           AND NOT EXISTS (SELECT 1 FROM pg_locks g WHERE g.pid = w.pid AND g.relation = '{other}'::regclass))"
    )
}

/// The server's `deadlock_timeout`, in milliseconds, pinned to
/// PostgreSQL's default: the bounds these tests compute from it assume 1 s,
/// so another value fails here instead of silently moving them.
async fn server_dt(pool: &PgPool) -> u64 {
    let mut conn = pool.acquire().await.unwrap();
    let dt = deadlock_timeout_ms(&mut conn).await.unwrap();
    assert_eq!(
        dt, 1_000,
        "these tests' bounds assume deadlock_timeout = 1s; the server has {dt} ms"
    );
    dt
}

/// `tables` resolved and merged as the run builds its set.
async fn set_of(conn: &mut sqlx::PgConnection, tables: &[(&str, TableLock)]) -> Vec<HeldLock> {
    let targets: Vec<LockTarget> = tables
        .iter()
        .map(|(table, lock)| LockTarget::Table {
            table: (*table).to_owned(),
            lock: *lock,
        })
        .collect();
    let mut set = Vec::new();
    merge_locks(&mut set, resolve_locks(conn, &targets).await.unwrap());
    set
}

/// [`lock_up_front`] of `tables` in a transaction of its own, in a task of
/// its own; the transaction is rolled back after it.
fn spawn_lock_up_front(
    pool: &PgPool,
    tables: &'static [(&'static str, TableLock)],
    budget_ms: u64,
    dt_ms: u64,
    is_worker: impl Fn(&Holder) -> bool + Send + Sync + 'static,
) -> tokio::task::JoinHandle<Result<Vec<LockAttempt>, MigrateError>> {
    let pool = pool.clone();
    tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let set = set_of(&mut tx, tables).await;
        let attempts = lock_up_front(&mut tx, &set, budget_ms, dt_ms, &is_worker).await;
        tx.rollback().await.unwrap();
        attempts
    })
}

async fn has_column(pool: &PgPool, table: &str, column: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_attribute WHERE attrelid = to_regclass($1) AND attname = $2 AND NOT attisdropped)",
    )
    .bind(table)
    .bind(column)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn has_constraint(pool: &PgPool, table: &str, name: &str) -> bool {
    let mut conn = pool.acquire().await.unwrap();
    constraint_exists(&mut conn, table, name).await.unwrap()
}

const AE: TableLock = TableLock::AccessExclusive;
const SRE: TableLock = TableLock::ShareRowExclusive;
const SUE: TableLock = TableLock::ShareUpdateExclusive;

/// One step alters `a` then `b` while a reader holds `b`: each
/// failed attempt lets go of `a`, so a reader of `a` gets in within one
/// attempt, and the run succeeds once `b`'s reader ends.
#[tokio::test]
async fn a_reader_of_a_locked_table_gets_in_between_attempts() {
    let Some(db) = fixture("uf-between").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.b").await;
    let run = spawn_migrate(
        &pool,
        steps(&[(
            "9301_two_tables",
            "ALTER TABLE ul.a ADD COLUMN IF NOT EXISTS f int;\nALTER TABLE ul.b ADD COLUMN IF NOT EXISTS f int;",
        )]),
    );
    wait_for(
        &pool,
        &waits_holding("ul.b", "AccessExclusiveLock", "ul.a"),
        "the run holding ul.a and waiting for ul.b",
    )
    .await;
    let bound = Duration::from_millis(3 * attempt_budget_ms(2, server_dt(&pool).await));
    let read = timed(&pool, "SELECT count(*) FROM ul.a", 5_000)
        .await
        .expect("the reader of ul.a gets in between attempts");
    assert!(read < bound, "the reader of ul.a waited {read:?}");
    holder.commit().await.unwrap();
    let done = run.await.unwrap().unwrap();
    assert_eq!(done.steps, ["9301_two_tables"]);
    assert_eq!(done.exclusive_lock_tables, ["ul.a", "ul.b"]);
    assert!(done.exclusive_lock_attempts >= 2, "{done:?}");
    assert!(has_column(&pool, "ul.a", "f").await && has_column(&pool, "ul.b", "f").await);
    db.drop().await;
}

/// Two pending steps, one per table: both tables are locked
/// together before the first step, so the first step's table is never held
/// while the run waits for the second's.
#[tokio::test]
async fn the_tables_of_every_pending_step_are_locked_together_up_front() {
    let Some(db) = fixture("uf-together").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.b").await;
    let run = spawn_migrate(
        &pool,
        steps(&[
            (
                "9311_first",
                "ALTER TABLE ul.a ADD COLUMN IF NOT EXISTS s int;",
            ),
            (
                "9312_second",
                "ALTER TABLE ul.b ADD COLUMN IF NOT EXISTS s int;",
            ),
        ]),
    );
    wait_for(
        &pool,
        &waits_holding("ul.b", "AccessExclusiveLock", "ul.a"),
        "the run holding ul.a and waiting for ul.b",
    )
    .await;
    let bound = Duration::from_millis(3 * attempt_budget_ms(2, server_dt(&pool).await));
    let read = timed(&pool, "SELECT count(*) FROM ul.a", 5_000)
        .await
        .expect("the reader of ul.a gets in between attempts");
    assert!(read < bound, "the reader of ul.a waited {read:?}");
    holder.commit().await.unwrap();
    let done = run.await.unwrap().unwrap();
    assert_eq!(done.steps, ["9311_first", "9312_second"]);
    assert_eq!(done.exclusive_lock_tables, ["ul.a", "ul.b"]);
    db.drop().await;
}

/// Our wait for `b` starts first, then the holder of `b` asks for
/// `a`, which we hold: our own deadlock check finds the cycle, our attempt
/// fails with 40P01 and is retried, and the other session goes on.
/// Keep the holder's deadlock check outside our attempt's budget where
/// the scratch role can set it. Otherwise the server default applies.
#[tokio::test]
async fn our_own_deadlock_is_retried_and_the_other_session_goes_on() {
    let Some(db) = fixture("uf-deadlock").await else {
        return;
    };
    let pool = db.pool.clone();
    let dt = server_dt(&pool).await;
    let (mut other, _) = holding(&pool, "SELECT count(*) FROM ul.b").await;
    // Two checks due a few milliseconds apart can run in either order
    // under load. Only the holder changes its timer, for this transaction.
    let raised = sqlx::query_scalar::<_, String>(
        "SELECT set_config('deadlock_timeout', '4s', true)
         WHERE has_parameter_privilege('deadlock_timeout', 'SET')",
    )
    .fetch_optional(&mut *other)
    .await
    .unwrap();
    if raised.is_none() {
        eprintln!(
            "scratch role cannot SET deadlock_timeout. Both sessions use {dt} ms, so either may detect the deadlock first"
        );
    }
    let run = spawn_lock_up_front(
        &pool,
        &[("ul.a", AE), ("ul.b", AE)],
        3 * dt,
        dt,
        cancellable_worker,
    );
    wait_for(
        &pool,
        &waits_holding("ul.b", "AccessExclusiveLock", "ul.a"),
        "our attempt holding ul.a and waiting for ul.b",
    )
    .await;
    sqlx::raw_sql("SELECT count(*) FROM ul.a")
        .execute(&mut *other)
        .await
        .expect("the other session gets ul.a once our attempt is rolled back");
    other.commit().await.unwrap();
    let attempts = run.await.unwrap().expect("a later attempt is granted");
    assert_eq!(
        attempts[0]
            .failed
            .as_ref()
            .map(|(table, code)| (table.as_str(), code.as_deref())),
        Some(("ul.b", Some("40P01"))),
        "{attempts:?}"
    );
    assert!(attempts.last().unwrap().failed.is_none(), "{attempts:?}");
    assert!(attempts.iter().all(|a| !a.probe), "{attempts:?}");
    db.drop().await;
}

#[test]
fn a_lock_timeout_and_a_deadlock_are_retried_and_nothing_else() {
    assert!(retryable_code(Some("55P03")));
    assert!(retryable_code(Some("40P01")));
    for other in [
        Some("57014"),
        Some("25P02"),
        Some("08006"),
        Some("23505"),
        None,
    ] {
        assert!(!retryable_code(other), "{other:?}");
    }
}

/// A table that isn't there at the start (an `IF EXISTS` target)
/// stays out of the set; the table beside it is taken.
#[tokio::test]
async fn a_table_absent_at_the_start_stays_out_of_the_set() {
    let Some(db) = fixture("uf-absent").await else {
        return;
    };
    let pool = db.pool.clone();
    let done = migrate(
        &pool,
        crate::SCHEMA_SQL,
        &steps(&[(
            "9321_absent",
            "ALTER TABLE IF EXISTS ul.gone ADD COLUMN IF NOT EXISTS z int;\n\
             ALTER TABLE IF EXISTS ul.gone ALTER COLUMN z SET DEFAULT 0;\n\
             ALTER TABLE ul.a ADD COLUMN IF NOT EXISTS z int;",
        )]),
    )
    .await
    .unwrap();
    assert_eq!(done.steps, ["9321_absent"]);
    assert_eq!(
        (done.exclusive_lock_tables, done.exclusive_lock_attempts),
        (vec!["ul.a".to_owned()], 1)
    );
    db.drop().await;
}

/// A failed attempt on an ACCESS EXCLUSIVE table names its readers:
/// the warning lists the reader's pid, its AccessShareLock and its kind.
#[tokio::test(flavor = "current_thread")]
async fn a_failed_attempt_names_the_readers_of_the_table() {
    let Some(db) = fixture("uf-report").await else {
        return;
    };
    let pool = db.pool.clone();
    let (logs, _capture) = crate::test_logs::capture();
    let (holder, holder_pid) = holding(&pool, "SELECT count(*) FROM ul.a").await;
    let run = spawn_migrate(
        &pool,
        steps(&[(
            "9331_report",
            "ALTER TABLE ul.a ADD COLUMN IF NOT EXISTS r int;",
        )]),
    );
    let failed = "the up-front table lock wasn't granted";
    let logged = tokio::time::timeout(Duration::from_secs(30), async {
        while !logs.text().contains(failed) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    if logged.is_err() {
        // Whether the run had stopped before an attempt, or attempted unseen.
        let run = tokio::time::timeout(Duration::from_secs(5), run).await;
        panic!("no failed attempt was logged; the run: {run:?}");
    }
    holder.commit().await.unwrap();
    run.await.unwrap().unwrap();
    let text = logs.text();
    let line = text.lines().find(|l| l.contains(failed)).unwrap();
    assert!(
        line.contains(&format!("holders={holder_pid} "))
            && line.contains("AccessShareLock")
            && line.contains("client backend"),
        "{line}"
    );
    db.drop().await;
}

/// A session of another database is never a holder: tables cloned from one
/// template keep their oids, and `pg_locks` covers the whole server. A
/// session of this database on the same table is.
#[tokio::test(flavor = "current_thread")]
async fn the_holders_are_this_databases_sessions() {
    let Some(db) = fixture("uh-here").await else {
        return;
    };
    let Some(other) =
        crate::scratch::OwnedDatabase::new("uh-other", crate::scratch::Schema::Full, 2).await
    else {
        db.drop().await;
        return;
    };
    let oid = "SELECT 'shop.trade_event'::regclass::oid::int8";
    let here: i64 = sqlx::query_scalar(oid).fetch_one(&db.pool).await.unwrap();
    let there: i64 = sqlx::query_scalar(oid)
        .fetch_one(&other.pool)
        .await
        .unwrap();
    assert_eq!(here, there, "both databases are clones of one template");
    let (elsewhere, elsewhere_pid) = holding(
        &other.pool,
        "LOCK TABLE shop.trade_event IN ROW EXCLUSIVE MODE",
    )
    .await;
    let (local, local_pid) = holding(
        &db.pool,
        "LOCK TABLE shop.trade_event IN ROW EXCLUSIVE MODE",
    )
    .await;
    let mut tx = db.pool.begin().await.unwrap();
    let pids: Vec<i32> = table_holders(&mut tx, "shop.trade_event", TableLock::AccessExclusive)
        .await
        .unwrap()
        .iter()
        .filter_map(|h| h.pid)
        .collect();
    tx.rollback().await.unwrap();
    assert_eq!(
        pids,
        [local_pid],
        "another database's session {elsewhere_pid} is no holder"
    );
    local.rollback().await.unwrap();
    elsewhere.rollback().await.unwrap();
    other.drop().await;
    db.drop().await;
}

/// The holders report reads `pg_stat_activity` afresh. PostgreSQL keeps one
/// copy of it per transaction, taken at the first read: a session that
/// connected after the run's first read and took its lock then had no row
/// in that copy, and read as a hidden session (joined inner, as not there
/// at all).
#[tokio::test(flavor = "current_thread")]
async fn the_holders_report_sees_a_session_that_came_after_its_first_read() {
    let Some(db) = fixture("uh-fresh").await else {
        return;
    };
    let pool = db.pool.clone();
    let mut tx = pool.begin().await.unwrap();
    let _: i64 = sqlx::query_scalar("SELECT count(*) FROM pg_stat_activity")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let options = pool
        .connect_options()
        .as_ref()
        .clone()
        .application_name("late-holder");
    let mut late = <sqlx::PgConnection as sqlx::Connection>::connect_with(&options)
        .await
        .unwrap();
    let late_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut late)
        .await
        .unwrap();
    sqlx::raw_sql("BEGIN; SELECT count(*) FROM ul.a")
        .execute(&mut late)
        .await
        .unwrap();
    let rows = table_holders(&mut tx, "ul.a", TableLock::AccessExclusive)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    <sqlx::PgConnection as sqlx::Connection>::close(late)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (
            rows[0].pid,
            rows[0].application.as_str(),
            rows[0].backend_type.as_deref()
        ),
        (Some(late_pid), "late-holder", Some("client backend")),
        "{rows:?}"
    );
    db.drop().await;
}

/// A holders read that fails is a diagnostic only: its own error comes back
/// and the run's transaction stays usable for the next attempt.
#[tokio::test(flavor = "current_thread")]
async fn a_failed_holders_read_leaves_the_transaction_usable() {
    let Some(db) = fixture("uh-fail").await else {
        return;
    };
    // The read names `pg_locks` unqualified: a view of that name ahead of
    // `pg_catalog` in the search path makes it fail.
    sqlx::raw_sql(
        "CREATE FUNCTION ul.fail() RETURNS boolean LANGUAGE plpgsql \
             AS $$ BEGIN RAISE EXCEPTION 'holders read failed'; END $$; \
         CREATE VIEW ul.pg_locks AS SELECT * FROM pg_catalog.pg_locks WHERE ul.fail()",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    // A reader of `a`, so a row reaches the failing filter.
    let (reader, _) = holding(&db.pool, "SELECT count(*) FROM ul.a").await;
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL search_path = ul, pg_catalog")
        .execute(&mut *tx)
        .await
        .unwrap();
    let read = table_holders(&mut tx, "ul.a", TableLock::AccessExclusive).await;
    assert!(
        read.as_ref()
            .is_err_and(|e| e.to_string().contains("holders read failed")),
        "{:?}",
        read.map(|rows| rows.len())
    );
    let still: i32 = sqlx::query_scalar("SELECT 1")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(still, 1);
    tx.rollback().await.unwrap();
    reader.rollback().await.unwrap();
    db.drop().await;
}

/// A step drops a constraint of `x` while a reader holds `x`, and
/// a later step adds a column to `a`: `x` is in the set, so the run waits
/// for it in bounded attempts holding nothing, never holding `a` while it
/// waits. With the constraint gone, the same statement is skipped and `x`
/// stays out of the set.
#[tokio::test]
async fn a_dropped_constraints_table_is_locked_up_front_with_the_others() {
    let Some(db) = fixture("uf-plain").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.x").await;
    let run = spawn_migrate(
        &pool,
        steps(&[
            (
                "9341_drop_check",
                "ALTER TABLE ul.x DROP CONSTRAINT IF EXISTS x_c_check;",
            ),
            (
                "9342_add_column",
                "ALTER TABLE ul.a ADD COLUMN IF NOT EXISTS w int;",
            ),
        ]),
    );
    wait_for(
        &pool,
        &waits_without("ul.x", "AccessExclusiveLock", "ul.a"),
        "the run waiting for ul.x",
    )
    .await;
    let bound = Duration::from_millis(3 * attempt_budget_ms(2, server_dt(&pool).await));
    let read = timed(&pool, "SELECT count(*) FROM ul.a", 5_000)
        .await
        .expect("the reader of ul.a gets in");
    assert!(read < bound, "the reader of ul.a waited {read:?}");
    holder.commit().await.unwrap();
    let done = run.await.unwrap().unwrap();
    assert_eq!(done.exclusive_lock_tables, ["ul.x", "ul.a"]);
    assert!(!has_constraint(&pool, "ul.x", "x_c_check").await);
    assert!(has_column(&pool, "ul.a", "w").await);

    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.x").await;
    let done = tokio::time::timeout(
        Duration::from_secs(5),
        migrate(
            &pool,
            crate::SCHEMA_SQL,
            &steps(&[(
                "9343_drop_again",
                "ALTER TABLE ul.x DROP CONSTRAINT IF EXISTS x_c_check;",
            )]),
        ),
    )
    .await
    .expect("a constraint already gone takes no lock")
    .unwrap();
    assert_eq!(done.steps, ["9343_drop_again"]);
    assert!(done.exclusive_lock_tables.is_empty(), "{done:?}");
    holder.commit().await.unwrap();
    db.drop().await;
}

/// A statement whose table lock the set doesn't hold (a
/// table whose state changed after the run's start) waits at most
/// [`EXCLUSIVE_LOCK_TIMEOUT`], even with the session's own `lock_timeout`
/// unbounded.
#[tokio::test]
async fn a_statement_the_set_misses_waits_at_most_the_bound() {
    let Some(db) = fixture("uf-guard").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.x").await;
    let stmt = "ALTER TABLE ul.x DROP CONSTRAINT IF EXISTS x_c_check";
    let kind = classify_step(stmt).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL lock_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    let started = Instant::now();
    let err = tokio::time::timeout(
        Duration::from_secs(30),
        run_step_statement(
            &mut tx,
            "9344_missed",
            stmt,
            &kind,
            &[],
            &HashSet::new(),
            false,
        ),
    )
    .await
    .expect("the guard bounds the wait")
    .expect_err("the reader outlasts the bound");
    assert_eq!(sqlstate(&err).as_deref(), Some("55P03"), "{err:?}");
    assert!(
        started.elapsed() >= Duration::from_millis(4_500),
        "{:?}",
        started.elapsed()
    );
    tx.rollback().await.unwrap();
    holder.commit().await.unwrap();
    db.drop().await;
}

/// How a statement's lock targets read in [`main_steps_lock_these_tables`].
fn render(targets: &[LockTarget]) -> String {
    if targets.is_empty() {
        return "-".to_owned();
    }
    targets
        .iter()
        .map(|t| match t {
            LockTarget::Table { table, lock } => format!("{table} {}", lock.sql()),
            LockTarget::Constraint { table, name } => format!("{table} constraint {name}"),
            LockTarget::Index { index } => format!("index {index}"),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// The table and mode every statement of every step of this binary
/// locks, as [`lock_targets`] reads it, one line per statement in order
/// (`-` for none: the backfills and the functions). A new step adds its
/// lines here. A statement form `lock_targets` doesn't match reads as `-`,
/// and the strict upgrade tests then report the locks it really takes.
#[test]
fn main_steps_lock_these_tables() {
    let linted = lint_steps(&parse_steps(crate::MIGRATIONS_SQL)).unwrap();
    let got: Vec<String> = linted
        .iter()
        .flat_map(|(name, statements)| {
            statements.iter().map(move |(stmt, kind)| {
                format!("{} {}", &name[..4], render(&lock_targets(stmt, kind)))
            })
        })
        .collect();
    let expected: Vec<&str> = MAIN_STEP_LOCKS.lines().filter(|l| !l.is_empty()).collect();
    assert_eq!(got, expected);
}

/// The attempt budget: n shares of 400 ms, never past 0.8 ×
/// `deadlock_timeout`, at least 1 ms.
#[test]
fn an_attempt_waits_at_most_its_budget() {
    for (n, dt, budget) in [
        (1, 1000, 400),
        (2, 1000, 800),
        (5, 1000, 800),
        (3, 50, 40),
        (100, 50, 40),
        (1, 1, 1),
    ] {
        assert_eq!(attempt_budget_ms(n, dt), budget, "({n}, {dt})");
    }
    for n in 1..40 {
        for dt in [2, 5, 50, 999, 1000, 1001, 5000] {
            let budget = attempt_budget_ms(n, dt);
            assert!(
                budget == 1 || budget * 5 <= dt * 4,
                "({n}, {dt}) → {budget}"
            );
        }
    }
}

/// Each `LOCK` waits for what is left of the
/// attempt: with a 4 s budget over two tables, a holder of the first that
/// ends 2.6 s into our wait still lets the first attempt succeed (a 2 s
/// share would have timed out).
#[tokio::test]
async fn each_lock_waits_for_what_is_left_of_the_attempt() {
    let Some(db) = fixture("uf-remainder").await else {
        return;
    };
    let pool = db.pool.clone();
    let dt = server_dt(&pool).await;
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.a").await;
    let run = spawn_lock_up_front(
        &pool,
        &[("ul.a", AE), ("ul.b", AE)],
        4_000,
        dt,
        cancellable_worker,
    );
    wait_for(
        &pool,
        &waits_without("ul.a", "AccessExclusiveLock", "ul.b"),
        "our attempt waiting for ul.a",
    )
    .await;
    // Past a per-lock share of the budget (2 s for two tables) by 600 ms,
    // and 1.4 s short of the whole budget.
    tokio::time::sleep(Duration::from_millis(2_600)).await;
    holder.commit().await.unwrap();
    let attempts = run.await.unwrap().unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(attempts[0].failed.is_none(), "{attempts:?}");
    db.drop().await;
}

/// One step references `t` from a foreign key (SHARE ROW
/// EXCLUSIVE), another adds a column to it (ACCESS EXCLUSIVE): the set takes
/// `t` once, where it first appears, in ACCESS EXCLUSIVE, and `pg_locks`
/// shows only that mode on it.
#[tokio::test]
async fn a_table_is_locked_once_in_the_strongest_mode_its_steps_need() {
    let Some(db) = fixture("uf-strongest").await else {
        return;
    };
    let pool = db.pool.clone();
    let migrations = steps(&[
        (
            "9351_fk",
            "ALTER TABLE ul.c ADD CONSTRAINT c_t_fk FOREIGN KEY (t_id) REFERENCES ul.t (id);",
        ),
        (
            "9352_column",
            "ALTER TABLE ul.t ADD COLUMN IF NOT EXISTS g int;",
        ),
    ]);
    let linted = lint_steps(&parse_steps(&migrations)).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let set = up_front_set(&mut tx, linted.iter().flat_map(|(_, s)| s))
        .await
        .unwrap();
    assert_eq!(
        set.iter()
            .map(|l| (l.name.as_str(), l.lock))
            .collect::<Vec<_>>(),
        [("ul.c", SRE), ("ul.t", AE)]
    );
    let dt = deadlock_timeout_ms(&mut tx).await.unwrap();
    lock_up_front(
        &mut tx,
        &set,
        attempt_budget_ms(set.len(), dt),
        dt,
        &cancellable_worker,
    )
    .await
    .unwrap();
    let held: Vec<(String, String)> = sqlx::query_as(
        "SELECT relation::regclass::text, mode FROM pg_locks \
         WHERE pid = pg_backend_pid() AND locktype = 'relation' \
           AND relation IN ('ul.c'::regclass, 'ul.t'::regclass) ORDER BY 1, 2",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert_eq!(
        held,
        [
            ("ul.c".to_owned(), "ShareRowExclusiveLock".to_owned()),
            ("ul.t".to_owned(), "AccessExclusiveLock".to_owned())
        ]
    );
    tx.rollback().await.unwrap();
    let done = migrate(&pool, crate::SCHEMA_SQL, &migrations)
        .await
        .unwrap();
    assert_eq!(done.exclusive_lock_tables, ["ul.c", "ul.t"]);
    assert!(has_constraint(&pool, "ul.c", "c_t_fk").await && has_column(&pool, "ul.t", "g").await);
    db.drop().await;
}

/// The set the run predicts for `migrations`, as (table, mode).
async fn predicted(pool: &PgPool, migrations: &str) -> Vec<(String, TableLock)> {
    let linted = lint_steps(&parse_steps(migrations)).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let set = up_front_set(&mut tx, linted.iter().flat_map(|(_, s)| s))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    set.into_iter().map(|l| (l.name, l.lock)).collect()
}

/// One step drops the CHECK `x_c_check` on `x`, the next adds a foreign
/// key of the same name on `x` referencing `a`. The add is predicted as the
/// drop leaves the constraints, so it runs and `a` is in the set; read from
/// the start-of-run catalog it was predicted skipped, and the strict run
/// failed on `a`'s lock.
#[tokio::test]
async fn a_constraint_dropped_then_added_again_is_predicted_to_run() {
    let Some(db) = fixture("uf-readd").await else {
        return;
    };
    let pool = db.pool.clone();
    let migrations = steps(&[
        (
            "9361_drop_check",
            "ALTER TABLE ul.x DROP CONSTRAINT IF EXISTS x_c_check;",
        ),
        (
            "9362_add_fk",
            "ALTER TABLE ul.x ADD CONSTRAINT x_c_check FOREIGN KEY (id) REFERENCES ul.a (id);",
        ),
    ]);
    assert_eq!(
        predicted(&pool, &migrations).await,
        [("ul.x".to_owned(), AE), ("ul.a".to_owned(), SRE)]
    );
    let done = migrate(&pool, crate::SCHEMA_SQL, &migrations)
        .await
        .unwrap();
    assert_eq!(done.exclusive_lock_tables, ["ul.x", "ul.a"]);
    let kind: String = sqlx::query_scalar(
        "SELECT contype::text FROM pg_constraint \
         WHERE conrelid = 'ul.x'::regclass AND conname = 'x_c_check'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kind, "f");
    db.drop().await;
}

/// One step adds a foreign key from `c` to `t`, a later one drops it. The
/// drop is predicted as the add leaves the constraints, so both tables are
/// in the set in ACCESS EXCLUSIVE, the mode the drop takes; read from the
/// start-of-run catalog the drop resolved to nothing, and the strict run
/// failed on the upgrade from SHARE ROW EXCLUSIVE.
#[tokio::test]
async fn a_constraint_added_then_dropped_is_predicted_with_both_tables() {
    let Some(db) = fixture("uf-adddrop").await else {
        return;
    };
    let pool = db.pool.clone();
    let migrations = steps(&[
        (
            "9363_add_fk",
            "ALTER TABLE ul.c ADD CONSTRAINT c_t_fk FOREIGN KEY (t_id) REFERENCES ul.t (id);",
        ),
        (
            "9364_drop_fk",
            "ALTER TABLE ul.c DROP CONSTRAINT IF EXISTS c_t_fk;",
        ),
    ]);
    assert_eq!(
        predicted(&pool, &migrations).await,
        [("ul.c".to_owned(), AE), ("ul.t".to_owned(), AE)]
    );
    let done = migrate(&pool, crate::SCHEMA_SQL, &migrations)
        .await
        .unwrap();
    assert_eq!(done.exclusive_lock_tables, ["ul.c", "ul.t"]);
    assert!(!has_constraint(&pool, "ul.c", "c_t_fk").await);
    db.drop().await;
}

/// The set locks each table alone (`LOCK TABLE ONLY`): a reader of an
/// inheritance child of a table in the set doesn't hold the attempt up, and
/// the child is left unlocked. Without ONLY the lock recursed into the
/// child and waited a budget of its own there.
#[tokio::test]
async fn the_set_locks_a_parent_without_its_children() {
    let Some(db) = fixture("uf-only").await else {
        return;
    };
    let pool = db.pool.clone();
    sqlx::raw_sql("CREATE TABLE ul.a_child () INHERITS (ul.a)")
        .execute(&pool)
        .await
        .unwrap();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ONLY ul.a_child").await;
    let mut tx = pool.begin().await.unwrap();
    let set = set_of(&mut tx, &[("ul.a", AE)]).await;
    let dt = server_dt(&pool).await;
    let attempts = lock_up_front(
        &mut tx,
        &set,
        attempt_budget_ms(set.len(), dt),
        dt,
        &cancellable_worker,
    )
    .await
    .unwrap();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let child: Vec<String> = sqlx::query_scalar(
        "SELECT mode FROM pg_locks WHERE pid = pg_backend_pid() \
           AND locktype = 'relation' AND relation = 'ul.a_child'::regclass",
    )
    .fetch_all(&mut *tx)
    .await
    .unwrap();
    assert!(child.is_empty(), "{child:?}");
    tx.rollback().await.unwrap();
    holder.commit().await.unwrap();
    db.drop().await;
}

/// A prepared transaction holds its locks with no session: never a worker
/// to cancel, so a conflicting one rules the probe out, even read as a
/// server process; the report names its gid and what ends it.
#[test]
fn a_prepared_transaction_rules_the_probe_out_and_is_named_by_its_gid() {
    let prepared = Holder {
        pid: None,
        prepared: Some("deploy-42".into()),
        application: "-".into(),
        mode: "ShareUpdateExclusiveLock".into(),
        age: "00:05:00".into(),
        backend_type: None,
        server_process: true,
        wraparound: None,
    };
    assert!(!cancellable_worker(&prepared));
    let worker = row(
        1,
        "ShareUpdateExclusiveLock",
        Some("autovacuum worker"),
        true,
    );
    assert!(probe_wanted(
        std::slice::from_ref(&worker),
        &cancellable_worker
    ));
    assert!(!probe_wanted(
        &[worker, prepared.clone()],
        &cancellable_worker
    ));
    let text = prepared.to_string();
    assert!(
        text.contains("prepared transaction 'deploy-42' ShareUpdateExclusiveLock")
            && text.contains("ROLLBACK PREPARED 'deploy-42'"),
        "{text}"
    );
}

/// A prepared transaction holding a table of the set is one of its holders:
/// its lock has no pid in `pg_locks`, so the report keeps it (no inner join
/// to the sessions, no `<>` on the pid), finds its gid, and the attempts'
/// log names it; it never takes the probe. The server needs
/// `max_prepared_transactions` above 0: tooling/dev.py starts the test
/// cluster with 2. A server with 0 skips the test, except in CI.
#[tokio::test(flavor = "current_thread")]
async fn a_prepared_transaction_is_reported_by_its_gid() {
    let Some(db) = fixture("uf-prepared").await else {
        return;
    };
    let pool = db.pool.clone();
    let max: String = sqlx::query_scalar("SHOW max_prepared_transactions")
        .fetch_one(&pool)
        .await
        .unwrap();
    if max == "0" {
        assert_ne!(
            std::env::var("GITHUB_ACTIONS").as_deref(),
            Ok("true"),
            "tooling/dev.py starts the test cluster with max_prepared_transactions=2"
        );
        eprintln!("skipping: max_prepared_transactions = 0");
        db.drop().await;
        return;
    }
    let (logs, _capture) = crate::test_logs::capture();
    // A gid is server-wide; the scratch database's name is unique.
    let gid: String = sqlx::query_scalar("SELECT 'uf-prepared-' || current_database()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for sql in [
        "BEGIN".to_owned(),
        "LOCK TABLE ul.b IN SHARE UPDATE EXCLUSIVE MODE".to_owned(),
        format!("PREPARE TRANSACTION '{gid}'"),
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .unwrap();
    }
    drop(conn);
    // Everything that can fail runs in a task of its own, so that the
    // rollback below always runs; the asserts come after it.
    let holders = {
        let pool = pool.clone();
        tokio::spawn(async move {
            let mut tx = pool.begin().await.unwrap();
            let rows = table_holders(&mut tx, "ul.b", AE).await.unwrap();
            tx.rollback().await.unwrap();
            rows
        })
        .await
    };
    let attempts = tokio::time::timeout(
        Duration::from_secs(30),
        spawn_lock_up_front(&pool, &[("ul.b", AE)], 100, 1_000, cancellable_worker),
    )
    .await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("ROLLBACK PREPARED '{gid}'")))
        .execute(&pool)
        .await
        .unwrap();

    let holders = holders.expect("the holders are read");
    assert_eq!(holders.len(), 1, "{holders:?}");
    let held = &holders[0];
    assert_eq!(
        (
            held.pid,
            held.prepared.as_deref(),
            held.mode.as_str(),
            held.server_process
        ),
        (None, Some(gid.as_str()), "ShareUpdateExclusiveLock", false),
        "{held:?}"
    );
    let failed = attempts
        .expect("the attempts end")
        .expect("the attempts don't panic");
    assert!(
        matches!(failed, Err(MigrateError::ExclusiveLock { .. })),
        "{failed:?}"
    );
    let text = logs.text();
    assert!(
        text.lines()
            .any(|l| l.contains("the up-front table lock wasn't granted")
                && l.contains(&format!("prepared transaction '{gid}'"))),
        "{text}"
    );
    assert!(!text.contains("probed an autovacuum"), "{text}");
    db.drop().await;
}

/// A run that backfills with a non-empty set warns before it locks, naming
/// the step and the set's tables, and reports the step; a run without a
/// backfill reports none.
#[tokio::test(flavor = "current_thread")]
async fn a_backfill_under_the_set_is_warned_about_and_reported() {
    let Some(db) = fixture("uf-backfill").await else {
        return;
    };
    let pool = db.pool.clone();
    let (logs, _capture) = crate::test_logs::capture();
    let done = migrate(
        &pool,
        crate::SCHEMA_SQL,
        &steps(&[
            (
                "9365_column",
                "ALTER TABLE ul.t ADD COLUMN IF NOT EXISTS h int;",
            ),
            ("9366_backfill", "UPDATE ul.t SET h = id WHERE h IS NULL;"),
        ]),
    )
    .await
    .unwrap();
    assert_eq!(done.backfills_under_lock, ["9366_backfill"]);
    let text = logs.text();
    assert!(
        text.lines().any(|l| l.contains("backfill or rewrite")
            && l.contains("9366_backfill")
            && l.contains("ul.t")),
        "{text}"
    );
    let done = migrate(
        &pool,
        crate::SCHEMA_SQL,
        &steps(&[(
            "9367_column",
            "ALTER TABLE ul.t ADD COLUMN IF NOT EXISTS k int;",
        )]),
    )
    .await
    .unwrap();
    assert!(done.backfills_under_lock.is_empty(), "{done:?}");
    db.drop().await;
}

/// A cancelled attempt (57014, `pg_cancel_backend`) is no lock timeout:
/// `lock_up_front` returns the error at once, with no pause and no retry
/// (a retry would wait another 3 s budget on the held table).
#[tokio::test]
async fn a_cancelled_attempt_fails_at_once() {
    let Some(db) = fixture("uf-cancel").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "SELECT count(*) FROM ul.a").await;
    let run = spawn_lock_up_front(&pool, &[("ul.a", AE)], 3_000, 1_000, cancellable_worker);
    wait_for(
        &pool,
        &waits_without("ul.a", "AccessExclusiveLock", "ul.b"),
        "our attempt waiting for ul.a",
    )
    .await;
    let cancelled: bool = sqlx::query_scalar(
        "SELECT pg_cancel_backend(pid) FROM pg_locks \
         WHERE locktype = 'relation' AND relation = 'ul.a'::regclass \
           AND NOT granted AND mode = 'AccessExclusiveLock'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(cancelled);
    let at = Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(10), run)
        .await
        .expect("the attempt ends at once")
        .unwrap()
        .unwrap_err();
    assert!(
        at.elapsed() < Duration::from_millis(2_000),
        "{:?}",
        at.elapsed()
    );
    match err {
        MigrateError::Sqlx(e) => assert_eq!(sqlstate(&e).as_deref(), Some("57014"), "{e}"),
        other => panic!("{other:?}"),
    }
    holder.commit().await.unwrap();
    db.drop().await;
}

fn row(pid: i32, mode: &str, backend_type: Option<&str>, server_process: bool) -> Holder {
    Holder {
        pid: Some(pid),
        prepared: None,
        application: "-".into(),
        mode: mode.into(),
        age: "-".into(),
        backend_type: backend_type.map(Into::into),
        server_process,
        wraparound: backend_type.map(|_| false),
    }
}

/// The probe's gate: of a failed table's holders, those whose mode
/// conflicts with the probe's (SHARE UPDATE EXCLUSIVE) must be at least one,
/// and every one a cancellable autovacuum worker. Readers and writers don't
/// count either way.
#[test]
fn the_probe_runs_when_only_cancellable_workers_conflict_with_it() {
    let worker = row(
        1,
        "ShareUpdateExclusiveLock",
        Some("autovacuum worker"),
        true,
    );
    let hidden_worker = row(2, "ShareUpdateExclusiveLock", None, true);
    let wraparound = Holder {
        wraparound: Some(true),
        ..worker.clone()
    };
    let client = |mode: &str| row(3, mode, Some("client backend"), false);
    let hidden_client = |mode: &str| row(4, mode, None, false);
    let cases: Vec<(&str, Vec<Holder>, bool)> = vec![
        ("an ordinary worker", vec![worker.clone()], true),
        ("a hidden server process", vec![hidden_worker.clone()], true),
        ("a wraparound worker", vec![wraparound.clone()], false),
        (
            "a client in SUE",
            vec![client("ShareUpdateExclusiveLock")],
            false,
        ),
        (
            "a hidden client in SUE",
            vec![hidden_client("ShareUpdateExclusiveLock")],
            false,
        ),
        (
            "a worker and a client in SUE",
            vec![worker.clone(), client("ShareUpdateExclusiveLock")],
            false,
        ),
        ("no rows", vec![], false),
        (
            "a worker and an AccessShare client",
            vec![worker.clone(), client("AccessShareLock")],
            true,
        ),
        (
            "a worker and a RowExclusive client",
            vec![worker.clone(), client("RowExclusiveLock")],
            true,
        ),
        (
            "a worker and a hidden AccessShare client",
            vec![worker.clone(), hidden_client("AccessShareLock")],
            true,
        ),
        (
            "a worker and a Share client",
            vec![worker.clone(), client("ShareLock")],
            false,
        ),
        (
            "a worker, a Share client and a SUE client",
            vec![
                worker.clone(),
                client("ShareLock"),
                client("ShareUpdateExclusiveLock"),
            ],
            false,
        ),
        (
            "AccessShare holders and no worker",
            vec![client("AccessShareLock"), hidden_client("AccessShareLock")],
            false,
        ),
    ];
    for (case, holders, probe) in cases {
        assert_eq!(probe_wanted(&holders, &cancellable_worker), probe, "{case}");
    }
}

/// The probe waits past `deadlock_timeout`, so our own deadlock
/// check runs while it waits.
#[test]
fn the_probe_waits_past_the_deadlock_timeout() {
    assert_eq!(probe_timeout_ms(1000), 1200);
    assert_eq!(probe_timeout_ms(50), 250);
    for dt in [0, 1, 50, 999, 1000, 5000, u64::MAX - 1] {
        assert!(probe_timeout_ms(dt) > dt, "{dt}");
    }
}

/// The set is `a` then `b`, both ACCESS EXCLUSIVE. A stand-in for
/// an autovacuum worker holds `b` in SHARE UPDATE EXCLUSIVE, and a reader
/// holds `b` through the failed attempt: the probe still runs. It waits for
/// `b` in SHARE UPDATE EXCLUSIVE, holding nothing of `a`, while a reader of
/// `a`, and a reader and a writer of `b`, each at 300 ms, go on, and it is
/// still waiting after them. Once the stand-in ends, the probe is granted,
/// and the next attempt follows with no pause and succeeds.
#[tokio::test]
async fn the_probe_holds_nothing_of_the_set_and_stalls_no_reader_or_writer() {
    let Some(db) = fixture("uf-probe").await else {
        return;
    };
    let pool = db.pool.clone();
    let (stand_in, stand_in_pid) =
        holding(&pool, "LOCK TABLE ul.b IN SHARE UPDATE EXCLUSIVE MODE").await;
    let (reader, _) = holding(&pool, "SELECT count(*) FROM ul.b").await;
    // A deadlock_timeout of 3 s for the probe's wait (3.2 s): our check
    // finds no worker to cancel, so the probe waits it out unless the
    // stand-in ends.
    let budget_ms = 400;
    let run = spawn_lock_up_front(
        &pool,
        &[("ul.a", AE), ("ul.b", AE)],
        budget_ms,
        3_000,
        move |h| h.pid == Some(stand_in_pid),
    );
    let probing = waits_without("ul.b", "ShareUpdateExclusiveLock", "ul.a");
    wait_for(&pool, &probing, "the probe waiting for ul.b alone").await;
    let seen = Instant::now();
    reader.commit().await.unwrap();
    for (sql, what) in [
        ("SELECT count(*) FROM ul.a", "a reader of ul.a"),
        ("SELECT count(*) FROM ul.b", "a reader of ul.b"),
        ("INSERT INTO ul.b VALUES (2)", "a writer of ul.b"),
    ] {
        timed(&pool, sql, 300)
            .await
            .unwrap_or_else(|code| panic!("{what} waited behind the probe: {code}"));
    }
    // Past the attempt's budget, so a probe that waited only that long is gone.
    tokio::time::sleep(Duration::from_millis(budget_ms + 500).saturating_sub(seen.elapsed())).await;
    assert!(
        holds(&pool, &probing).await,
        "the probe still waits after them"
    );
    stand_in.commit().await.unwrap();
    let attempts = run.await.unwrap().unwrap();
    assert_eq!(attempts.len(), 3, "{attempts:?}");
    assert!(
        !attempts[0].probe
            && attempts[0]
                .failed
                .as_ref()
                .is_some_and(|(table, _)| table == "ul.b"),
        "{attempts:?}"
    );
    assert!(
        attempts[1].probe && attempts[1].failed.is_none(),
        "{attempts:?}"
    );
    assert!(
        !attempts[2].probe && attempts[2].failed.is_none(),
        "{attempts:?}"
    );
    let gap = attempts[2]
        .started
        .saturating_duration_since(attempts[1].ended);
    assert!(
        gap < EXCLUSIVE_LOCK_PAUSE,
        "a pause of {gap:?} after the probe"
    );
    db.drop().await;
}

/// A view stays out of the set: `LOCK TABLE` on it would lock its
/// base tables too. Its statement runs under the bound, with no panic of
/// the guard.
#[tokio::test]
async fn a_view_stays_out_of_the_set() {
    let Some(db) = fixture("uf-view").await else {
        return;
    };
    let pool = db.pool.clone();
    let stmt = "COMMENT ON COLUMN ul.v.id IS 'view id'";
    let kind = classify_step(stmt).unwrap();
    assert_eq!(
        lock_targets(stmt, &kind),
        [LockTarget::Table {
            table: "ul.v".into(),
            lock: SUE
        }]
    );
    let mut conn = pool.acquire().await.unwrap();
    let statements = [(stmt.to_owned(), kind)];
    assert!(
        up_front_set(&mut conn, statements.iter())
            .await
            .unwrap()
            .is_empty()
    );
    drop(conn);
    let done = migrate(
        &pool,
        crate::SCHEMA_SQL,
        &steps(&[("9361_view_comment", &format!("{stmt};"))]),
    )
    .await
    .unwrap();
    assert_eq!(done.steps, ["9361_view_comment"]);
    assert!(done.exclusive_lock_tables.is_empty(), "{done:?}");
    let comment: Option<String> = sqlx::query_scalar("SELECT col_description('ul.v'::regclass, 1)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(comment.as_deref(), Some("view id"));
    db.drop().await;
}

/// `mode_conflicts` (and so `conflicting_modes`) is PostgreSQL's own
/// conflict table: for each mode a request can take and each mode a session
/// can hold, a `NOWAIT` request fails exactly when the held mode is listed.
#[tokio::test]
async fn the_conflicting_modes_are_postgresqls() {
    let Some(db) = fixture("uf-conflicts").await else {
        return;
    };
    let pool = db.pool.clone();
    let modes = [
        ("ACCESS SHARE", "AccessShareLock"),
        ("ROW SHARE", "RowShareLock"),
        ("ROW EXCLUSIVE", "RowExclusiveLock"),
        ("SHARE UPDATE EXCLUSIVE", "ShareUpdateExclusiveLock"),
        ("SHARE", "ShareLock"),
        ("SHARE ROW EXCLUSIVE", "ShareRowExclusiveLock"),
        ("EXCLUSIVE", "ExclusiveLock"),
        ("ACCESS EXCLUSIVE", "AccessExclusiveLock"),
    ];
    for (asked_sql, asked) in modes {
        for (sql, name) in modes {
            let (held, _) = holding(&pool, &format!("LOCK TABLE ul.a IN {sql} MODE")).await;
            let mut asking = pool.begin().await.unwrap();
            let conflicts = sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE ul.a IN {asked_sql} MODE NOWAIT"
            )))
            .execute(&mut *asking)
            .await
            .is_err();
            assert_eq!(
                conflicts,
                mode_conflicts(asked).unwrap().contains(&name),
                "{asked} against a held {name}"
            );
            asking.rollback().await.unwrap();
            held.rollback().await.unwrap();
        }
    }
    for lock in [SUE, SRE, AE] {
        assert_eq!(
            lock.conflicting_modes(),
            mode_conflicts(lock.mode()).unwrap()
        );
        assert_eq!(
            lock.sql(),
            modes.iter().find(|(_, m)| *m == lock.mode()).unwrap().0
        );
    }
    db.drop().await;
}

/// A set lock covers a held mode when it waits for everyone that mode waits
/// for: SHARE ROW EXCLUSIVE covers SHARE (`CREATE INDEX`'s), SHARE UPDATE
/// EXCLUSIVE and itself, and only ACCESS EXCLUSIVE covers EXCLUSIVE.
#[test]
fn a_set_lock_covers_the_modes_it_waits_for_everyone_of() {
    let strong = [
        "ShareUpdateExclusiveLock",
        "ShareLock",
        "ShareRowExclusiveLock",
        "ExclusiveLock",
        "AccessExclusiveLock",
    ];
    let covered = |lock: TableLock| -> Vec<&str> {
        strong.iter().copied().filter(|m| lock.covers(m)).collect()
    };
    assert_eq!(covered(SUE), ["ShareUpdateExclusiveLock"]);
    assert_eq!(
        covered(SRE),
        [
            "ShareUpdateExclusiveLock",
            "ShareLock",
            "ShareRowExclusiveLock"
        ]
    );
    assert_eq!(covered(AE), strong);
    for lock in [SUE, SRE, AE] {
        assert!(lock.covers("AccessShareLock"), "{lock:?}");
        assert!(!lock.covers("NotALock"), "{lock:?}");
    }
}

/// The strict check: the locks above ROW EXCLUSIVE a session holds on tables that
/// predate the run are each covered by the set, or reported. ROW EXCLUSIVE
/// and a table the run created are never reported.
#[tokio::test]
async fn the_locks_the_set_does_not_cover_are_reported() {
    let Some(db) = fixture("uf-uncovered").await else {
        return;
    };
    let mut tx = db.pool.begin().await.unwrap();
    let set = set_of(&mut tx, &[("ul.a", SRE), ("ul.b", SRE), ("ul.t", SUE)]).await;
    sqlx::raw_sql(
        "LOCK TABLE ul.a IN SHARE MODE; LOCK TABLE ul.b IN EXCLUSIVE MODE; \
         LOCK TABLE ul.t IN SHARE UPDATE EXCLUSIVE MODE; LOCK TABLE ul.x IN ROW EXCLUSIVE MODE; \
         LOCK TABLE ul.c IN SHARE ROW EXCLUSIVE MODE; CREATE TABLE ul.n (id int)",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    let made: HashSet<Object> = [Object::Relation("ul.n".into())].into_iter().collect();
    let missed = uncovered_locks(&mut tx, &set, &made).await.unwrap();
    assert_eq!(
        missed,
        [
            ("ul.b".to_string(), "ExclusiveLock".to_string()),
            ("ul.c".to_string(), "ShareRowExclusiveLock".to_string()),
        ]
    );
    let missed = uncovered_locks(&mut tx, &set, &HashSet::new())
        .await
        .unwrap();
    assert!(
        missed.contains(&("ul.n".to_string(), "AccessExclusiveLock".to_string())),
        "a table the run didn't create is checked: {missed:?}"
    );
    tx.rollback().await.unwrap();
    db.drop().await;
}

/// A strict run checks the locks a statement really took: one whose targets
/// name nothing (here a bare `LOCK TABLE`, taken as a plain statement) but
/// that locks a table the set doesn't hold fails the test.
#[tokio::test]
async fn a_strict_run_fails_on_a_lock_the_targets_miss() {
    let Some(db) = fixture("uf-strict").await else {
        return;
    };
    let pool = db.pool.clone();
    let outcome = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        let _ = run_step_statement(
            &mut tx,
            "9352_missed",
            "LOCK TABLE ul.a IN SHARE MODE",
            &StepStatement::Plain,
            &[],
            &HashSet::new(),
            true,
        )
        .await;
    })
    .await;
    let panic = outcome.expect_err("the strict check panics").into_panic();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        message.contains("the statement took locks the up-front set doesn't cover")
            && message.contains("ul.a")
            && message.contains("ShareLock"),
        "{message}"
    );
    db.drop().await;
}

/// A strict run charges a statement only with the locks it took: one the run
/// held before it (here ACCESS EXCLUSIVE on `ul.b`, as a schema release or
/// the ledger's creation takes) passes a statement that takes nothing, and
/// the next statement's own miss still fails, naming only its table.
#[tokio::test]
async fn a_strict_run_charges_a_statement_only_with_the_locks_it_took() {
    let Some(db) = fixture("uf-strict-before").await else {
        return;
    };
    let pool = db.pool.clone();
    let outcome = tokio::spawn(async move {
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql("LOCK TABLE ul.b IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *tx)
            .await
            .unwrap();
        run_step_statement(
            &mut tx,
            "9353_after_a_release",
            "SELECT 1",
            &StepStatement::Plain,
            &[],
            &HashSet::new(),
            true,
        )
        .await
        .unwrap();
        let _ = run_step_statement(
            &mut tx,
            "9354_missed",
            "LOCK TABLE ul.a IN SHARE MODE",
            &StepStatement::Plain,
            &[],
            &HashSet::new(),
            true,
        )
        .await;
    })
    .await;
    let panic = outcome
        .expect_err("the second statement's miss panics")
        .into_panic();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    assert!(
        message.contains("step 9354_missed")
            && message.contains("ul.a")
            && message.contains("ShareLock")
            && !message.contains("ul.b"),
        "{message}"
    );
    db.drop().await;
}

/// A statement whose lock the targets miss waits at most the bound in
/// production too, not the session's own `lock_timeout` (none here).
#[tokio::test]
async fn a_lock_the_targets_miss_waits_at_most_the_bound() {
    let Some(db) = fixture("uf-r2").await else {
        return;
    };
    let pool = db.pool.clone();
    let (holder, _) = holding(&pool, "INSERT INTO ul.a VALUES (2)").await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL lock_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    let started = Instant::now();
    let err = tokio::time::timeout(
        Duration::from_secs(30),
        run_step_statement(
            &mut tx,
            "9353_missed",
            "LOCK TABLE ul.a IN SHARE MODE",
            &StepStatement::Plain,
            &[],
            &HashSet::new(),
            false,
        ),
    )
    .await
    .expect("the bound ends the wait")
    .expect_err("the writer outlasts the bound");
    assert_eq!(sqlstate(&err).as_deref(), Some("55P03"), "{err:?}");
    assert!(
        started.elapsed() >= Duration::from_millis(4_500),
        "{:?}",
        started.elapsed()
    );
    tx.rollback().await.unwrap();
    holder.rollback().await.unwrap();
    db.drop().await;
}

/// An `UPDATE` keeps the session's own `lock_timeout` (its waits are on
/// rows): the backfill sees the session's 0, not the bound.
#[tokio::test]
async fn an_update_keeps_the_sessions_own_lock_timeout() {
    let Some(db) = fixture("uf-update").await else {
        return;
    };
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::raw_sql("SET LOCAL lock_timeout = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    let stmt = "UPDATE ul.a SET id = 2 WHERE current_setting('lock_timeout') = '0'";
    run_step_statement(
        &mut tx,
        "9354_backfill",
        stmt,
        &classify_step(stmt).unwrap(),
        &[],
        &HashSet::new(),
        true,
    )
    .await
    .unwrap();
    let id: i32 = sqlx::query_scalar("SELECT id FROM ul.a")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(id, 2);
    tx.rollback().await.unwrap();
    db.drop().await;
}

/// The server check over every form `classify_step` accepts, main's and the ones main
/// doesn't use yet: with the set its targets predict held, the statement takes no
/// lock above ROW EXCLUSIVE the set doesn't cover (checked by the server's
/// `pg_locks`, not by another reading of the levels), and no mode is
/// stronger than the locks the server takes. A comment on a table's
/// constraint, trigger, policy or rule locks that object, and the table only
/// in ACCESS SHARE, so it needs no set.
#[tokio::test]
async fn every_step_form_takes_only_the_locks_its_targets_name() {
    let Some(db) = fixture("uf-forms").await else {
        return;
    };
    let pool = db.pool.clone();
    // The server's side of the lexer's two sets (`pg_newline`, `pg_space`):
    // a bare `\r` ends a `--` comment, and `\v` is whitespace.
    for sql in ["SELECT 1 -- x\r+ 1", "SELECT 1\x0B+ 1"] {
        let sum: i32 = sqlx::query_scalar(sql).fetch_one(&pool).await.unwrap();
        assert_eq!(sum, 2, "{sql:?}");
    }
    sqlx::raw_sql(
        "ALTER TABLE ul.b ADD COLUMN a_id int; \
         ALTER TABLE ul.b ADD CONSTRAINT b_a_fk FOREIGN KEY (a_id) REFERENCES ul.a (id); \
         CREATE INDEX b_a_idx ON ul.b (a_id); \
         CREATE FUNCTION ul.trg() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$; \
         CREATE TRIGGER b_trg BEFORE INSERT ON ul.b FOR EACH ROW EXECUTE FUNCTION ul.trg(); \
         CREATE POLICY b_pol ON ul.b USING (true); \
         CREATE RULE b_rule AS ON UPDATE TO ul.b DO ALSO NOTHING; \
         CREATE TABLE ul.n (id int NOT NULL); \
         CREATE TYPE ul.e AS ENUM ('a'); \
         ALTER TABLE ops.rate_limit_buckets SET LOGGED",
    )
    .execute(&pool)
    .await
    .unwrap();
    let forms = [
        ("ALTER TABLE ul.c ADD COLUMN IF NOT EXISTS n int", 1),
        (
            "ALTER TABLE ul.c ADD COLUMN IF NOT EXISTS m1 int, ADD COLUMN IF NOT EXISTS m2 int",
            1,
        ),
        (
            "ALTER TABLE ul.c ADD COLUMN IF NOT EXISTS t2 int REFERENCES ul.t (id)",
            2,
        ),
        (
            "ALTER TABLE ul.c ADD CONSTRAINT c_t_fk FOREIGN KEY (t_id) REFERENCES ul.t(id)",
            2,
        ),
        (
            "ALTER TABLE ul.x ADD CONSTRAINT x_d_check CHECK (id < 100)",
            1,
        ),
        ("ALTER TABLE ul.x ADD CONSTRAINT x_id_key UNIQUE (id)", 1),
        ("ALTER TABLE ul.n ADD CONSTRAINT n_pkey PRIMARY KEY (id)", 1),
        ("ALTER TABLE ul.x DROP CONSTRAINT IF EXISTS x_c_check", 1),
        ("ALTER TABLE ul.b DROP CONSTRAINT IF EXISTS b_a_fk", 2),
        ("ALTER TABLE ul.a ALTER COLUMN id SET DEFAULT 7", 1),
        ("ALTER TABLE ul.a ALTER COLUMN id DROP DEFAULT", 1),
        ("ALTER TABLE ul.c ALTER COLUMN t_id DROP NOT NULL", 1),
        (
            "ALTER TABLE ul.a SET (autovacuum_vacuum_scale_factor = 0)",
            1,
        ),
        ("ALTER TABLE ul.a RESET (autovacuum_vacuum_scale_factor)", 1),
        ("ALTER TABLE ops.rate_limit_buckets SET UNLOGGED", 1),
        ("ALTER TYPE ul.e ADD VALUE IF NOT EXISTS 'z'", 0),
        (
            "CREATE OR REPLACE FUNCTION ul.trg() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$",
            0,
        ),
        (
            "CREATE FUNCTION ul.f_0123456789ab(a int) RETURNS int LANGUAGE sql AS 'SELECT a'",
            0,
        ),
        (
            "CREATE OR REPLACE TRIGGER b_trg BEFORE INSERT ON ul.b FOR EACH ROW EXECUTE FUNCTION ul.trg()",
            1,
        ),
        ("COMMENT ON TABLE ul.a IS 'a'", 1),
        ("COMMENT ON COLUMN ul.a.id IS 'id'", 1),
        ("COMMENT ON CONSTRAINT x_c_check ON ul.x IS 'c'", 0),
        ("COMMENT ON TRIGGER b_trg ON ul.b IS 't'", 0),
        ("COMMENT ON POLICY b_pol ON ul.b IS 'p'", 0),
        ("COMMENT ON RULE b_rule ON ul.b IS 'r'", 0),
        ("DROP INDEX IF EXISTS ul.b_a_idx", 1),
        ("UPDATE ul.a SET id = id", 0),
    ];
    for (stmt, tables) in forms {
        let kind = classify_step(stmt).unwrap();
        let mut tx = pool.begin().await.unwrap();
        let set = up_front_set(&mut tx, [(stmt.to_string(), kind.clone())].iter())
            .await
            .unwrap();
        for held in &set {
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE {} IN {} MODE",
                held.name,
                held.lock.sql()
            )))
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.to_owned()))
            .execute(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{stmt}: {e}"));
        let missed = uncovered_locks(&mut tx, &set, &HashSet::new())
            .await
            .unwrap();
        assert!(missed.is_empty(), "{stmt}: {missed:?} beyond {set:?}");
        // The server's check comes first; then the count pins the targets.
        assert_eq!(set.len(), tables, "{stmt}: {set:?}");
        tx.rollback().await.unwrap();
        // And no table's predicted mode is stronger than the statement needs:
        // run alone, the server takes locks on it that the predicted mode
        // covers and the next weaker one doesn't. A stronger prediction would
        // hold that table's readers or writers for every deploy's lock.
        let mut tx = pool.begin().await.unwrap();
        sqlx::raw_sql(sqlx::AssertSqlSafe(stmt.to_owned()))
            .execute(&mut *tx)
            .await
            .unwrap_or_else(|e| panic!("{stmt}: {e}"));
        for held in &set {
            let taken: Vec<String> = sqlx::query_scalar(
                "SELECT mode FROM pg_catalog.pg_locks \
                 WHERE pid = pg_backend_pid() AND locktype = 'relation' \
                   AND relation = $1::oid AND granted",
            )
            .bind(held.oid)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
            let needed = [
                TableLock::ShareUpdateExclusive,
                TableLock::ShareRowExclusive,
                TableLock::AccessExclusive,
            ]
            .into_iter()
            .find(|lock| taken.iter().all(|mode| lock.covers(mode)));
            assert_eq!(
                Some(held.lock),
                needed,
                "{stmt}: {} predicted {:?}, the server took {taken:?}",
                held.name,
                held.lock
            );
        }
        tx.rollback().await.unwrap();
    }
    db.drop().await;
}

/// A `DROP CONSTRAINT IF EXISTS` on an absent table is not skipped. It
/// fails as PostgreSQL fails it, and with `ALTER TABLE IF EXISTS` it does
/// nothing.
#[tokio::test]
async fn a_dropped_constraint_on_an_absent_table_fails_unless_the_table_is_optional() {
    let Some(db) = fixture("uf-n2").await else {
        return;
    };
    let err = migrate(
        &db.pool,
        crate::SCHEMA_SQL,
        &steps(&[(
            "9355_typo",
            "ALTER TABLE ul.missing DROP CONSTRAINT IF EXISTS m_check;",
        )]),
    )
    .await
    .expect_err("PostgreSQL's error");
    assert!(err.to_string().contains("does not exist"), "{err}");
    migrate(
        &db.pool,
        crate::SCHEMA_SQL,
        &steps(&[(
            "9355_optional",
            "ALTER TABLE IF EXISTS ul.missing DROP CONSTRAINT IF EXISTS m_check;",
        )]),
    )
    .await
    .unwrap();
    db.drop().await;
}

/// `main_steps_lock_these_tables`'s listing: per statement of main's steps, in order, the step's
/// number and the table locks it takes. Checked once against an independent
/// reading of the step files; a new step appends its lines.
const MAIN_STEP_LOCKS: &str = r#"
0001 credits.purchases ACCESS EXCLUSIVE
0001 credits.purchases ACCESS EXCLUSIVE
0001 credits.purchases ACCESS EXCLUSIVE
0001 credits.purchases ACCESS EXCLUSIVE
0002 shop.chain_cursor constraint chain_cursor_indexer_known
0002 shop.chain_cursor ACCESS EXCLUSIVE
0003 shop.lists ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations constraint authorizations_status_check
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 credits.authorizations ACCESS EXCLUSIVE
0004 index credits.authorizations_expiry_idx
0005 shop.broker_purchases constraint broker_purchases_mode_known
0005 shop.broker_purchases ACCESS EXCLUSIVE
0006 shop.chain_cursor constraint chain_cursor_indexer_known
0006 shop.chain_cursor ACCESS EXCLUSIVE
0007 explore.place ACCESS EXCLUSIVE
0007 explore.place ACCESS EXCLUSIVE
0007 -
0007 explore.event ACCESS EXCLUSIVE
0007 explore.event ACCESS EXCLUSIVE
0007 -
0007 social.communities ACCESS EXCLUSIVE
0007 social.communities ACCESS EXCLUSIVE
0007 -
0008 social.scene_stream_access ACCESS EXCLUSIVE
0008 social.scene_stream_access ACCESS EXCLUSIVE
0008 social.scene_stream_access ACCESS EXCLUSIVE
0010 -
0010 -
0010 -
0011 land_authz.index_cursor ACCESS EXCLUSIVE
0012 -
0013 social.island_takeover_receipts ACCESS EXCLUSIVE
0013 social.island_takeover_receipts ACCESS EXCLUSIVE
0014 explore.event_profile_settings ACCESS EXCLUSIVE
0016 explore.place_reports ACCESS EXCLUSIVE
0016 explore.place_reports ACCESS EXCLUSIVE
0016 -
0017 social.notifications ACCESS EXCLUSIVE
0018 explore.event_moderation_hooks ACCESS EXCLUSIVE
0018 explore.event_moderation_hooks ACCESS EXCLUSIVE
0018 explore.event_moderation_hooks ACCESS EXCLUSIVE
0018 index explore.event_moderation_hooks_due_idx
0018 index explore.event_moderation_hooks_creator_idx
0019 index explore.event_moderation_hooks_due_idx
0020 social.communities ACCESS EXCLUSIVE
0020 social.communities ACCESS EXCLUSIVE
0020 social.communities ACCESS EXCLUSIVE
0020 social.communities ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 social.referral_progress ACCESS EXCLUSIVE
0021 -
0021 social.referral_progress ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 social.communities ACCESS EXCLUSIVE
0022 camera_reel.images ACCESS EXCLUSIVE
0023 social.referral_progress ACCESS EXCLUSIVE
0023 social.referral_progress ACCESS EXCLUSIVE
0024 social.referral_progress ACCESS EXCLUSIVE
0024 social.referral_progress ACCESS EXCLUSIVE
0024 social.referral_progress ACCESS EXCLUSIVE
0024 -
0024 -
0025 social.referral_login_receipts ACCESS EXCLUSIVE
0026 content.snapshots ACCESS EXCLUSIVE
0026 -
0027 -
0027 -
0028 shop.items ACCESS EXCLUSIVE
0029 explore.place_moderation ACCESS EXCLUSIVE
0029 -
0029 explore.place_interaction_counts ACCESS EXCLUSIVE
0029 explore.place_interaction_counts ACCESS EXCLUSIVE
0029 explore.event_profile_settings ACCESS EXCLUSIVE
0029 explore.event_profile_settings ACCESS EXCLUSIVE
0029 explore.event_moderation_hooks constraint event_moderation_hooks_kind_check
0029 explore.event_moderation_hooks ACCESS EXCLUSIVE
0029 explore.event_moderation_hooks constraint event_moderation_hooks_kind_check
0029 explore.event_moderation_hooks ACCESS EXCLUSIVE
0029 explore.event_moderation_hooks ACCESS EXCLUSIVE
0029 explore.event_moderation_hooks ACCESS EXCLUSIVE
0029 explore.event_moderation_hooks ACCESS EXCLUSIVE
0029 explore.user_likes ACCESS EXCLUSIVE
0029 explore.user_likes ACCESS EXCLUSIVE
0029 explore.place_interaction_counts ACCESS EXCLUSIVE
0030 -
0030 index explore.place_like_score_guarded_place_only_idx
0030 index explore.place_like_score_guarded_world_only_idx
0030 explore.place ACCESS EXCLUSIVE
0030 explore.place_world_local ACCESS EXCLUSIVE
0030 -
0030 -
0030 explore.event ACCESS EXCLUSIVE
0032 shop.chain_cursor constraint chain_cursor_indexer_known
0032 shop.chain_cursor ACCESS EXCLUSIVE
0033 -
0033 -
0034 shop.nft_bid constraint nft_bid_status_known
0034 shop.nft_bid ACCESS EXCLUSIVE
0035 explore.mirror_state ACCESS EXCLUSIVE
0036 credits.authorizations ACCESS EXCLUSIVE
0037 social.badge_definitions ACCESS EXCLUSIVE
0037 social.user_badge_progress ACCESS EXCLUSIVE
0037 -
0037 -
0037 -
0037 -
0037 -
0037 -
0037 -
0037 -
0037 -
0037 social.badge_definitions ACCESS EXCLUSIVE
0037 social.badge_definitions ACCESS EXCLUSIVE
0037 social.badge_definitions ACCESS EXCLUSIVE
0037 social.badge_tiers ACCESS EXCLUSIVE
0037 social.badge_tiers ACCESS EXCLUSIVE
0037 social.badge_tiers ACCESS EXCLUSIVE
0037 social.badge_tiers ACCESS EXCLUSIVE
0037 social.user_badge_progress ACCESS EXCLUSIVE
0038 social.client_events ACCESS EXCLUSIVE
0038 social.client_events ACCESS EXCLUSIVE
0039 worlds.worlds ACCESS EXCLUSIVE
0039 -
0039 -
0040 shop.nft_event ACCESS EXCLUSIVE
0041 social.community_signed_actions ACCESS EXCLUSIVE
0041 -
0042 economy.transactions ACCESS EXCLUSIVE
0043 credits.captcha_challenges ACCESS EXCLUSIVE
0044 camera_reel.images ACCESS EXCLUSIVE
0044 camera_reel.images ACCESS EXCLUSIVE
0045 camera_reel.images ACCESS EXCLUSIVE
0046 social.player_report_evidence ACCESS EXCLUSIVE
0047 shop.notification_cursor constraint notification_cursor_producer_known
0047 shop.notification_cursor ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0048 shop.broker_purchases ACCESS EXCLUSIVE
0049 land_authz.index_cursor ACCESS EXCLUSIVE
0049 land_authz.index_cursor ACCESS EXCLUSIVE
0049 land_authz.index_cursor ACCESS EXCLUSIVE
0050 explore.poster constraint poster_type_known
0050 explore.poster ACCESS EXCLUSIVE
0051 explore_api.auth_identities ACCESS EXCLUSIVE
0052 shop.chain_cursor constraint chain_cursor_indexer_known
0052 shop.chain_cursor ACCESS EXCLUSIVE
0053 shop.notification_cursor constraint notification_cursor_producer_known
0053 shop.notification_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor ACCESS EXCLUSIVE
0054 shop.chain_cursor constraint chain_cursor_quarantine_reason
0054 shop.chain_cursor ACCESS EXCLUSIVE
0055 shop.chain_cursor ACCESS EXCLUSIVE
0056 signatures.rentals ACCESS EXCLUSIVE
0056 signatures.rentals ACCESS EXCLUSIVE
0056 signatures.rentals ACCESS EXCLUSIVE
0057 worlds.thumbnail_aliases ACCESS EXCLUSIVE
0058 social.scene_stream_cleanup ACCESS EXCLUSIVE
0058 social.scene_stream_cleanup ACCESS EXCLUSIVE
0058 explore.place_removal_pending ACCESS EXCLUSIVE
0058 social.scene_stream_access ACCESS EXCLUSIVE
0058 explore.place ACCESS EXCLUSIVE
0058 explore.place_world_local ACCESS EXCLUSIVE
0058 explore.place_removal_pending ACCESS EXCLUSIVE
0058 explore.place_removal_pending ACCESS EXCLUSIVE
0058 -
0059 shop.chain_cursor constraint chain_cursor_indexer_known
0059 shop.chain_cursor ACCESS EXCLUSIVE
0059 shop.rental_event constraint rental_event_network_known
0059 shop.rental_event ACCESS EXCLUSIVE
0060 shop.chain_cursor constraint chain_cursor_indexer_known
0060 shop.chain_cursor ACCESS EXCLUSIVE
0061 content.processed_snapshots ACCESS EXCLUSIVE
0062 -
0062 shop.chain_cursor SHARE ROW EXCLUSIVE
0063 shop.chain_cursor constraint chain_cursor_indexer_known
0063 shop.chain_cursor ACCESS EXCLUSIVE
0064 shop.sale_event ACCESS EXCLUSIVE
0064 shop.sale_event ACCESS EXCLUSIVE
0064 shop.chain_cursor ACCESS EXCLUSIVE
0065 shop.items ACCESS EXCLUSIVE
0065 shop.items ACCESS EXCLUSIVE
0065 shop.collection_hint ACCESS EXCLUSIVE
0065 shop.collection_seed ACCESS EXCLUSIVE
0066 land_authz.index_cursor ACCESS EXCLUSIVE
0066 shop.chain_cursor ACCESS EXCLUSIVE
0066 explore_api.map_grid ACCESS EXCLUSIVE
0067 signatures.rental_assets ACCESS EXCLUSIVE
0068 shop.sale_event ACCESS EXCLUSIVE
0068 shop.sale_event ACCESS EXCLUSIVE
0068 shop.nft_bid ACCESS EXCLUSIVE
0069 shop.trades ACCESS EXCLUSIVE
0069 shop.trades ACCESS EXCLUSIVE
0069 shop.trade_chain_state ACCESS EXCLUSIVE
0069 shop.trade_chain_state ACCESS EXCLUSIVE
0070 shop.mirror_state ACCESS EXCLUSIVE
0070 shop.mirror_state ACCESS EXCLUSIVE
0070 -
0070 shop.collections ACCESS EXCLUSIVE
0071 shop.chain_cursor ACCESS EXCLUSIVE
0071 -
0071 shop.chain_cursor constraint chain_cursor_sepolia_trade_v1
0071 shop.chain_cursor ACCESS EXCLUSIVE
0072 shop.items ACCESS EXCLUSIVE
0072 shop.mirror_state ACCESS EXCLUSIVE
0072 -
0072 shop.mirror_state constraint mirror_state_verified_item_rows
0072 shop.mirror_state ACCESS EXCLUSIVE
0073 land_authz.authz_event ACCESS EXCLUSIVE
0073 land_authz.authz_event ACCESS EXCLUSIVE
0078 shop.sale_publication ACCESS EXCLUSIVE
0079 credits.season_goals constraint season_goals_goal_id_check
0079 credits.season_goals ACCESS EXCLUSIVE
0080 builder.uploaded_contents SHARE UPDATE EXCLUSIVE
0081 shop.items ACCESS EXCLUSIVE
0082 builder.collections constraint collections_contract_published_check
0082 builder.collections constraint collections_pending_not_published_check
0083 builder.collections ACCESS EXCLUSIVE
0083 builder.collections ACCESS EXCLUSIVE
0083 builder.collections ACCESS EXCLUSIVE
0083 builder.collections ACCESS EXCLUSIVE
0084 builder.item_contents ACCESS EXCLUSIVE
0084 builder.item_contents constraint item_contents_hash_fkey
0085 builder.item_contents ACCESS EXCLUSIVE
0085 -
0085 builder.item_contents ACCESS EXCLUSIVE
0086 builder.items ACCESS EXCLUSIVE
0086 -
0086 builder.items ACCESS EXCLUSIVE
0087 builder.collections ACCESS EXCLUSIVE
0088 builder.collections ACCESS EXCLUSIVE
0088 builder.collections ACCESS EXCLUSIVE
0088 builder.collections ACCESS EXCLUSIVE
0089 builder.collections ACCESS EXCLUSIVE
0089 builder.collections ACCESS EXCLUSIVE
0089 -
0090 -
0091 builder.uploaded_contents constraint uploaded_contents_size_check
0091 builder.uploaded_contents ACCESS EXCLUSIVE
0092 builder.validation_requests constraint validation_requests_trigger_check
0092 builder.validation_requests ACCESS EXCLUSIVE
0093 builder.slot_usage_cheques ACCESS EXCLUSIVE
0093 builder.slot_usage_cheques constraint slot_usage_cheques_collection_id_fkey
0093 builder.slot_usage_cheques SHARE ROW EXCLUSIVE + builder.collections SHARE ROW EXCLUSIVE
0094 shop.third_party_registry_event ACCESS EXCLUSIVE
0094 land_authz.index_cursor ACCESS EXCLUSIVE
0094 -
0094 land_authz.index_cursor SHARE ROW EXCLUSIVE
0095 builder.collections constraint collections_contract_address_lowercase_check
0095 builder.collections ACCESS EXCLUSIVE
0096 credits.revocations ACCESS EXCLUSIVE
0096 credits.revocations ACCESS EXCLUSIVE
0096 credits.revocations ACCESS EXCLUSIVE
0097 builder.uploaded_contents ACCESS EXCLUSIVE
0098 shop.collection_event_tx ACCESS EXCLUSIVE
0098 shop.collection_event_tx ACCESS EXCLUSIVE
0098 shop.collection_event_tx constraint collection_event_tx_strict
0098 shop.collection_event_tx ACCESS EXCLUSIVE
0099 credits.authorization_lines constraint authorization_lines_sale_kind_check
0099 credits.authorization_lines ACCESS EXCLUSIVE
0099 credits.authorization_lines constraint authorization_lines_asset_kind_check
0099 credits.authorization_lines ACCESS EXCLUSIVE
0101 shop.escrow_actions ACCESS EXCLUSIVE
0101 shop.escrow_actions ACCESS EXCLUSIVE
0101 shop.escrow_actions ACCESS EXCLUSIVE
0101 shop.name_transfers ACCESS EXCLUSIVE
0101 shop.name_transfers ACCESS EXCLUSIVE
0101 shop.name_transfers ACCESS EXCLUSIVE
0101 shop.escrow_actions ACCESS EXCLUSIVE
0101 shop.name_transfers ACCESS EXCLUSIVE
0102 -
0102 -
0103 social.community_voice_chat_users ACCESS EXCLUSIVE
0103 social.private_voice_chat_participants ACCESS EXCLUSIVE
0104 -
0104 -
0104 -
0104 -
0105 -
0105 -
0105 -
0105 -
0106 explore.place_ranking constraint place_ranking_known_keys
0106 explore.place_ranking ACCESS EXCLUSIVE
0107 explore.moderation_hooks ACCESS EXCLUSIVE
0107 explore.moderation_hooks constraint moderation_hooks_channel_check
0107 explore.moderation_hooks ACCESS EXCLUSIVE
0107 explore.moderation_hooks constraint moderation_hooks_kind_check
0107 explore.moderation_hooks ACCESS EXCLUSIVE
0108 social.livekit_webhook_events ACCESS EXCLUSIVE
0109 content.deployments SHARE UPDATE EXCLUSIVE
0110 shop.broker_purchases ACCESS EXCLUSIVE
0111 shop.escrow_actions ACCESS EXCLUSIVE
0111 shop.name_transfers ACCESS EXCLUSIVE
0112 shop.escrow_actions ACCESS EXCLUSIVE
0113 social.world_admission_reservations ACCESS EXCLUSIVE
0114 -
0115 explore.event ACCESS EXCLUSIVE
0115 -
0116 ops.rate_limit_buckets ACCESS EXCLUSIVE
0117 land_authz.token_right ACCESS EXCLUSIVE
0117 -
0117 -
0118 builder.terms_acceptances ACCESS EXCLUSIVE
0119 -
0119 shop.trade_assets ACCESS EXCLUSIVE
0119 shop.trade_assets_item ACCESS EXCLUSIVE
0119 -
0119 shop.trade_assets_item ACCESS EXCLUSIVE
0119 shop.trade_assets_item SHARE ROW EXCLUSIVE + shop.trade_assets SHARE ROW EXCLUSIVE
0120 credits.payment_reversals ACCESS EXCLUSIVE
0121 shop.land_listing ACCESS EXCLUSIVE
0122 shop.nft SHARE UPDATE EXCLUSIVE
0123 shop.land_listing ACCESS EXCLUSIVE
0124 social.player_report_evidence ACCESS EXCLUSIVE
0125 shop.land_listing ACCESS EXCLUSIVE
0126 credits.purchases ACCESS EXCLUSIVE
0126 credits.purchases ACCESS EXCLUSIVE
0127 credits.wallets ACCESS EXCLUSIVE
0127 credits.purchases ACCESS EXCLUSIVE
0127 credits.purchases ACCESS EXCLUSIVE
0127 credits.purchases ACCESS EXCLUSIVE
0128 shop.account_listing_state ACCESS EXCLUSIVE
0128 shop.account_listing_token ACCESS EXCLUSIVE
0129 -
0129 -
0130 shop.campaigns ACCESS EXCLUSIVE
0130 shop.campaigns ACCESS EXCLUSIVE
0130 shop.campaigns ACCESS EXCLUSIVE
0130 shop.campaigns ACCESS EXCLUSIVE
0130 -
0131 explore_api.mirror_passes SHARE UPDATE EXCLUSIVE
0132 land_authz.token_right ACCESS EXCLUSIVE
0133 index ops.blob_handoff_pins_expires_at_idx
0134 -
0135 shop.land_data ACCESS EXCLUSIVE
0136 -
"#;
