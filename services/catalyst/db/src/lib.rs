pub mod read_scope;
pub mod schema_migrate;
#[cfg(test)]
mod test_logs;

use parking_lot::Mutex;
use std::collections::HashMap;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions, PgSslMode};
use thiserror::Error;

pub const SCHEMA_IDENTITY: &str = "catalyst";
/// Version 3 separates pending-call uniqueness from retained media-room history.
/// Databases stamped version 2 need the reviewed private-voice release before startup.
pub const SCHEMA_VERSION: i32 = 3;
/// `schema/*.sql` rendered in name order by build.rs; `catalyst schema print`
/// writes the same text.
pub const SCHEMA_SQL: &str = include_str!(concat!(env!("OUT_DIR"), "/schema.sql"));
/// `schemas/migrations/*.sql` rendered in name order by build.rs: the additive
/// steps `catalyst schema migrate` applies to a database stamped before them
/// (`schema_migrate`); `catalyst schema print --migrations` writes the same text.
pub const MIGRATIONS_SQL: &str = include_str!(concat!(env!("OUT_DIR"), "/migrations.sql"));
/// The reviewed release that takes a database stamped `SCHEMA_VERSION - 1` to
/// `SCHEMA_VERSION` (`schemas/releases/v3-private-voice-pending.sql`, rendered
/// by build.rs without its psql commands, transaction lines and includes).
/// `catalyst schema migrate --release` runs it in its own transaction.
pub const RELEASE_SQL: &str = include_str!(concat!(env!("OUT_DIR"), "/release.sql"));

/// Every connection runs with this path and clock; application SQL is
/// schema-qualified anyway, and no request ever changes either.
const SESSION_OPTIONS: &[(&str, &str)] = &[("search_path", "content,meta"), ("TimeZone", "UTC")];

/// Missing function signatures in input order, checked in one catalog query.
/// Signatures use PostgreSQL's `to_regprocedure` spelling; query errors remain
/// SQLx errors so callers can preserve their domain's operator guidance.
pub async fn missing_functions(pool: &PgPool, signatures: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT signature FROM unnest($1::text[]) WITH ORDINALITY AS functions(signature, position) \
         WHERE to_regprocedure(signature) IS NULL ORDER BY position",
    )
    .bind(signatures)
    .fetch_all(pool)
    .await
}

#[derive(Debug, Clone)]
pub struct PoolSettings {
    pub max_connections: u32,
    pub idle_timeout_secs: u64,
    pub acquire_timeout_secs: Option<u64>,
    pub statement_timeout_ms: u32,
}

impl Default for PoolSettings {
    fn default() -> Self {
        Self {
            max_connections: 20,
            idle_timeout_secs: 60,
            acquire_timeout_secs: Some(10),
            statement_timeout_ms: 60_000,
        }
    }
}

#[derive(Debug, Error)]
pub enum PoolError {
    #[error("invalid postgres connection string: {0}")]
    InvalidUrl(sqlx::Error),

    #[error("sslmode=verify-ca is not supported")]
    VerifyCaUnsupported,

    #[error(
        "sslrootcert or PGSSLROOTCERT is set, but only sslmode=verify-full checks the server certificate"
    )]
    RootCertIgnored,

    #[error("PGSSLMODE={0:?} is not a recognised sslmode")]
    UnknownPgSslMode(String),

    #[error(transparent)]
    Connect(sqlx::Error),
}

/// The schema identity `bootstrap` verified, per pool (keyed by
/// host:port/database). Every connection the pool opens afterwards checks
/// `meta.schema` against it: a database dropped and recreated underneath a
/// running node (seen on the shared lab cluster) otherwise reconnects
/// silently and serves the empty replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaStamp {
    identity: String,
    version: i32,
    applied_at: chrono::NaiveDateTime,
}

static VERIFIED: Mutex<Option<HashMap<String, SchemaStamp>>> = Mutex::new(None);

fn pool_key(opts: &PgConnectOptions) -> String {
    format!(
        "{}:{}/{}",
        opts.get_host(),
        opts.get_port(),
        opts.get_database().unwrap_or("")
    )
}

fn verified_stamp(key: &str) -> Option<SchemaStamp> {
    VERIFIED.lock().as_ref().and_then(|m| m.get(key).cloned())
}

fn remember_stamp(key: String, stamp: SchemaStamp) {
    VERIFIED
        .lock()
        .get_or_insert_with(HashMap::new)
        .insert(key, stamp);
}

async fn read_stamp<'e, E>(executor: E) -> sqlx::Result<Option<SchemaStamp>>
where
    E: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    let row: Option<(String, i32, chrono::NaiveDateTime)> =
        sqlx::query_as("SELECT identity, version, applied_at FROM meta.schema WHERE id = 1")
            .fetch_optional(executor)
            .await?;
    Ok(row.map(|(identity, version, applied_at)| SchemaStamp {
        identity,
        version,
        applied_at,
    }))
}

/// The shared pool: per-session GUCs are set once at connect time (no
/// per-request SET LOCAL round trip), and once `bootstrap` has verified the
/// schema, every new connection re-reads `meta.schema` and is refused (the
/// acquire fails, loudly) when the identity, version or `applied_at` moved.
///
/// Every acquire also runs [`read_scope`]'s one statement in place of the
/// liveness ping: inside a read scope, the scope's statement bound and
/// `application_name`; outside one, both reset to the values set here. A
/// connection that fails it is closed and replaced, as a failed ping was.
pub async fn connect_pool(url: &str, settings: &PoolSettings) -> Result<PgPool, PoolError> {
    let statement_timeout = settings.statement_timeout_ms.to_string();
    let mut options: Vec<(&str, &str)> = vec![
        ("statement_timeout", statement_timeout.as_str()),
        ("idle_in_transaction_session_timeout", "30000"),
        // A backend whose client vanished (kill -9 under a long statement)
        // notices within 10 s instead of holding its locks until the
        // statement ends: the 2026-09-25 market live run saw the killed
        // node's land_authz fold block the restarted node's fold for 60 s.
        ("client_connection_check_interval", "10000"),
    ];
    options.extend(SESSION_OPTIONS.iter().copied());
    let connect_opts: PgConnectOptions = url
        .parse::<PgConnectOptions>()
        .map_err(PoolError::InvalidUrl)?
        .options(options);
    check_tls(url, &connect_opts)?;

    let mut pool_opts = PgPoolOptions::new()
        .max_connections(settings.max_connections)
        .idle_timeout(std::time::Duration::from_secs(settings.idle_timeout_secs));
    if let Some(secs) = settings.acquire_timeout_secs {
        pool_opts = pool_opts.acquire_timeout(std::time::Duration::from_secs(secs));
    }
    let key = pool_key(&connect_opts);
    pool_opts = pool_opts
        .after_connect(move |conn, _meta| {
            let key = key.clone();
            Box::pin(async move {
                check_stamp(&key, &mut *conn).await?;
                read_scope::prepare(conn, true).await
            })
        })
        .test_before_acquire(false)
        .before_acquire(|conn, _meta| {
            Box::pin(async move { read_scope::prepare(conn, false).await.map(|()| true) })
        });

    pool_opts
        .connect_with(connect_opts)
        .await
        .map_err(PoolError::Connect)
}

/// Whether `pool`'s sessions start read-only (`transaction_read_only`): a hot
/// standby, or `default_transaction_read_only` set in the URL, the role or the
/// database.
pub async fn sessions_read_only(pool: &PgPool) -> sqlx::Result<bool> {
    let setting: String = sqlx::query_scalar("SELECT current_setting('transaction_read_only')")
        .fetch_one(pool)
        .await?;
    Ok(setting == "on")
}

/// Refuses a new connection when `meta.schema` no longer matches the stamp
/// `bootstrap` verified for this pool's database (none verified yet: any).
async fn check_stamp(key: &str, conn: &mut sqlx::PgConnection) -> sqlx::Result<()> {
    let Some(expected) = verified_stamp(key) else {
        return Ok(());
    };
    match read_stamp(conn).await {
        Ok(Some(stamp)) if stamp == expected => Ok(()),
        other => {
            tracing::error!(
                database = %key,
                expected = ?expected,
                found = ?other,
                "meta.schema changed under the running node: the database was replaced or reset; refusing the connection"
            );
            Err(sqlx::Error::Configuration(
                "meta.schema no longer matches the schema verified at startup (database replaced?)"
                    .into(),
            ))
        }
    }
}

/// How many connections the server admits to this role on this database: its
/// `max_connections` less the slots it reserves, capped by the role's and the
/// database's own limits where one is set. A pooler in front has its own
/// limit, which this cannot see.
pub async fn connection_limit(pool: &PgPool) -> sqlx::Result<u32> {
    let (server, role, database): (i32, Option<i32>, Option<i32>) = sqlx::query_as(
        "SELECT current_setting('max_connections')::int
                - current_setting('superuser_reserved_connections')::int
                - coalesce(current_setting('reserved_connections', true)::int, 0),
                (SELECT rolconnlimit FROM pg_roles WHERE rolname = current_user),
                (SELECT datconnlimit FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(pool)
    .await?;
    // -1 is "no limit" in both catalogs.
    let limit = [role, database]
        .into_iter()
        .flatten()
        .filter(|limit| *limit >= 0)
        .fold(server, i32::min);
    Ok(u32::try_from(limit).unwrap_or(0))
}

/// Refuses the TLS settings sqlx would silently weaken, then logs the mode in effect.
pub fn check_tls(url: &str, opts: &PgConnectOptions) -> Result<(), PoolError> {
    let sslmode = opts.get_ssl_mode();
    let root_cert = std::env::var("PGSSLROOTCERT").is_ok_and(|cert| !cert.is_empty())
        || url_names_root_cert(url);
    refuse_weakened_tls(
        sslmode,
        std::env::var("PGSSLMODE").ok().as_deref(),
        root_cert,
    )?;
    tracing::info!(?sslmode, "connecting to PostgreSQL");
    Ok(())
}

fn refuse_weakened_tls(
    sslmode: PgSslMode,
    pgsslmode: Option<&str>,
    root_cert: bool,
) -> Result<(), PoolError> {
    if let Some(env) = pgsslmode.filter(|env| !env.is_empty())
        && env.parse::<PgSslMode>().is_err()
    {
        return Err(PoolError::UnknownPgSslMode(env.to_owned()));
    }
    match sslmode {
        // sqlx's verify-ca skips the hostname check and needs a process-wide rustls provider.
        PgSslMode::VerifyCa => Err(PoolError::VerifyCaUnsupported),
        PgSslMode::Prefer | PgSslMode::Require if root_cert => Err(PoolError::RootCertIgnored),
        _ => Ok(()),
    }
}

fn url_names_root_cert(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.query_pairs().any(|(key, value)| {
            matches!(&*key, "sslrootcert" | "ssl-root-cert" | "ssl-ca") && !value.is_empty()
        })
    })
}

#[derive(Debug, Error)]
pub enum BootstrapError {
    #[error(
        "meta.schema is missing: this database has no catalyst schema. Apply it once with \
         `catalyst schema apply` (runs schema.sql); startup never creates or resets data"
    )]
    SchemaMissing,

    #[error(
        "schema mismatch: database has identity {identity:?} version {version}, \
         this binary needs {SCHEMA_IDENTITY:?} version {SCHEMA_VERSION}"
    )]
    Mismatch { identity: String, version: i32 },

    #[error(
        "the database lacks part of this binary's schema: {0}. It was stamped by an earlier \
         binary; run `catalyst schema migrate` as the administrative role (the schema oneshot \
         does on every activation) to create them"
    )]
    Layout(String),

    #[error("reading the schema layout: {0}")]
    LayoutCheck(#[from] crate::schema_migrate::LayoutError),

    #[error("reading schema migration policy: {0}")]
    MigrationCheck(#[from] crate::schema_migrate::MigrateError),

    #[error("reading meta.schema: {0}")]
    Sqlx(#[from] sqlx::Error),
}

/// Verifies the schema identity/version before anything else touches the
/// database, and remembers the stamp so the pool refuses a connection to a
/// replaced database from then on. Read-only by design.
pub async fn bootstrap(pool: &PgPool) -> Result<(), BootstrapError> {
    let stamp = read_stamp(pool).await.map_err(|e| match &e {
        sqlx::Error::Database(db) if matches!(db.code().as_deref(), Some("42P01" | "3F000")) => {
            BootstrapError::SchemaMissing
        }
        _ => BootstrapError::Sqlx(e),
    })?;
    match stamp {
        Some(stamp) if stamp.identity == SCHEMA_IDENTITY && stamp.version == SCHEMA_VERSION => {
            tracing::info!(
                identity = %stamp.identity,
                version = stamp.version,
                applied_at = %stamp.applied_at,
                "schema verified"
            );
            let status = crate::schema_migrate::status(pool, SCHEMA_SQL, MIGRATIONS_SQL).await?;
            if !status.drifted_steps.is_empty() || status.refused_step.is_some() {
                return Err(BootstrapError::Layout(status.lines().join("; ")));
            }
            let gaps = status.gaps;
            let fatal = gaps.fatal();
            if !fatal.is_empty() {
                return Err(BootstrapError::Layout(fatal.join(", ")));
            }
            let indexes = gaps.indexes();
            if !indexes.is_empty() {
                tracing::warn!(missing = %indexes.join(", "), "indexes of this binary's schema are missing; `catalyst schema migrate` creates them");
            }
            // content lists sort their files under upstream's collation
            // (content queries.rs), a glibc locale the
            // cluster must know whatever the database's own collation is
            let collation: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_collation WHERE collname = 'en_US.utf8')",
            )
            .fetch_one(pool)
            .await?;
            if !collation {
                return Err(BootstrapError::Layout(
                    "collation en_US.utf8 is not defined on this cluster".into(),
                ));
            }
            remember_stamp(pool_key(&pool.connect_options()), stamp);
            Ok(())
        }
        Some(stamp) => Err(BootstrapError::Mismatch {
            identity: stamp.identity,
            version: stamp.version,
        }),
        None => Err(BootstrapError::SchemaMissing),
    }
}

#[derive(Debug, Error)]
pub enum EncodingError {
    #[error(
        "unsupported PostgreSQL server_encoding {0}: catalyst requires UTF8; no schema changes were applied"
    )]
    Unsupported(String),
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

/// Check before DDL: Unicode JSON escapes in expression indexes require UTF8.
async fn require_utf8(pool: &PgPool) -> Result<(), EncodingError> {
    let encoding: String = sqlx::query_scalar("SHOW server_encoding")
        .fetch_one(pool)
        .await?;
    if encoding != "UTF8" {
        return Err(EncodingError::Unsupported(encoding));
    }
    Ok(())
}

#[derive(Debug, Error)]
pub enum ApplySchemaError {
    #[error(transparent)]
    Encoding(#[from] EncodingError),
    #[error("refusing to apply schema.sql: meta.schema already exists in this database")]
    AlreadyApplied,

    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),

    #[error(transparent)]
    MigrationPolicy(#[from] crate::schema_migrate::MigrateError),
}

/// Administrative only (`catalyst schema apply`): runs the rendered schema on
/// an empty database and refuses when a schema is already there. The steps
/// of `schemas/migrations/` still active in this version are recorded as carried
/// from birth. Retired steps gain no receipt; `schema migrate` never runs them.
pub async fn apply_schema(pool: &PgPool) -> Result<(), ApplySchemaError> {
    require_utf8(pool).await?;
    // One apply at a time per process: the DDL holds a lock per object it
    // creates until commit, and parallel applies (the test suites create a
    // database per module) exhaust the cluster's shared lock table
    // (max_locks_per_transaction * max_connections: "out of shared memory").
    static APPLYING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = APPLYING.lock().await;
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('meta.schema') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if exists {
        return Err(ApplySchemaError::AlreadyApplied);
    }
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(SCHEMA_SQL).execute(&mut *tx).await?;
    let steps =
        crate::schema_migrate::fresh_steps(crate::schema_migrate::parse_steps(MIGRATIONS_SQL))?;
    crate::schema_migrate::record_steps(&mut *tx, &steps, true).await?;
    tx.commit().await?;
    tracing::info!(
        identity = SCHEMA_IDENTITY,
        version = SCHEMA_VERSION,
        steps = steps.len(),
        "schema applied"
    );
    Ok(())
}

/// `pool` shares one throwaway database per test process for uuid-scoped
/// fixtures; `isolated_pool` creates a fresh database per call for tests
/// that read or rewrite whole tables; [`OwnedDatabase`] is a fresh database
/// a test drops itself, blank or seeded. `CATALYST_TEST_RUN_ID` selects a
/// `catalyst_<run>_<pid>_*` namespace; without it the prefix is
/// `catalyst_test_lib_<pid>_*`. Databases live on the cluster
/// `CATALYST_TEST_DATABASE_URL` names and are cloned from the schema's
/// template (`catalyst_tpl_<hash>`, shared by every run) unless blank. The
/// database in that URL is never touched. Cleanup selects only dead
/// processes in the requested namespace. Processes sharing a namespace must
/// also share one PID namespace.
#[cfg(any(test, feature = "scratch"))]
#[allow(
    clippy::print_stderr,
    reason = "test support names its databases on stderr"
)]
pub mod scratch {
    use super::*;
    use tokio::sync::OnceCell;

    static URL: OnceCell<Option<String>> = OnceCell::const_new();

    pub(super) fn prefix_for_run(run: Option<&str>) -> Result<String, &'static str> {
        match run {
            None => Ok("catalyst_test_lib_".to_string()),
            Some(run)
                if (1..=8).contains(&run.len())
                    && run.bytes().all(|c| c.is_ascii_alphanumeric()) =>
            {
                Ok(format!("catalyst_{run}_"))
            }
            Some(_) => Err("CATALYST_TEST_RUN_ID must contain 1 to 8 ASCII letters or digits"),
        }
    }

    fn run_prefix() -> String {
        let run = std::env::var("CATALYST_TEST_RUN_ID").ok();
        prefix_for_run(run.as_deref()).expect("valid scratch database run ID")
    }

    pub(super) fn scoped_pid(name: &str, prefix: &str) -> Option<u32> {
        if !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return None;
        }
        name.strip_prefix(prefix)?.split('_').next()?.parse().ok()
    }

    /// The scratch database's URL; `None` (skip) without `CATALYST_TEST_DATABASE_URL`.
    pub async fn url() -> Option<String> {
        URL.get_or_init(create).await.clone()
    }

    /// A pool over the scratch database with the process's session options.
    pub async fn pool(max_connections: u32) -> Option<PgPool> {
        let url = url().await?;
        Some(
            connect_pool(
                &url,
                &PoolSettings {
                    max_connections,
                    ..Default::default()
                },
            )
            .await
            .expect("connecting to the scratch test database"),
        )
    }

    /// A fresh database for a test that reads or rewrites whole tables.
    /// It follows the shared database's process-based cleanup lifecycle.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn isolated_pool(max_connections: u32) -> Option<PgPool> {
        let url = create().await?;
        Some(
            connect_pool(
                &url,
                &PoolSettings {
                    max_connections,
                    ..Default::default()
                },
            )
            .await
            .expect("connecting to the isolated test database"),
        )
    }

    /// What an [`OwnedDatabase`] starts with.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Schema {
        /// schema.sql, as a fresh node bootstraps it.
        Full,
        /// Nothing: the test applies its own (an older schema, a fault fixture).
        Blank,
    }

    /// A database of one test's own in its run's scratch namespace,
    /// for tests that rewrite whole tables, install their own schema or need
    /// fixtures no other test may see. [`OwnedDatabase::drop`] removes it; a
    /// test that panics first leaves it to the next process's sweep.
    #[cfg(any(test, feature = "test-support"))]
    pub struct OwnedDatabase {
        /// Connected with the process's session options ([`connect_pool`]).
        pub pool: PgPool,
        /// The database's URL, for tests that connect as another role.
        pub url: String,
        admin: PgPool,
        name: String,
    }

    #[cfg(any(test, feature = "test-support"))]
    impl OwnedDatabase {
        /// `None` (skip) without `CATALYST_TEST_DATABASE_URL`. `tag` is part
        /// of the database name, so it holds only letters, digits, `_` and `-`.
        pub async fn new(tag: &str, schema: Schema, max_connections: u32) -> Option<Self> {
            assert!(
                tag.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
                "test database tag {tag:?} holds only letters, digits, _ and -"
            );
            let (admin, name, url) = create_database(Some(tag), schema).await?;
            let pool = connect_pool(
                &url,
                &PoolSettings {
                    max_connections,
                    ..Default::default()
                },
            )
            .await
            .unwrap_or_else(|e| panic!("connecting to {name}: {e}"));
            Some(Self {
                pool,
                url,
                admin,
                name,
            })
        }

        pub fn name(&self) -> &str {
            &self.name
        }

        /// Closes the pool and drops the database, even with clients still
        /// connected elsewhere.
        pub async fn drop(self) {
            self.pool.close().await;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE \"{}\" WITH (FORCE)",
                self.name
            )))
            .execute(&self.admin)
            .await
            .unwrap_or_else(|e| panic!("DROP DATABASE {}: {e}", self.name));
            self.admin.close().await;
        }
    }

    async fn create() -> Option<String> {
        let (admin, name, url) = create_database(None, Schema::Full).await?;
        admin.close().await;
        eprintln!("lib tests: scratch database {name}");
        Some(url)
    }

    /// Creates a `<run prefix><pid>[_<tag>]_<rand>` database, empty or
    /// cloned from the schema template, after sweeping its run's dead
    /// processes' ones; returns the admin pool (on the cluster's `postgres`
    /// database), its name and its URL.
    async fn create_database(
        tag: Option<&str>,
        schema: Schema,
    ) -> Option<(PgPool, String, String)> {
        let base = std::env::var("CATALYST_TEST_DATABASE_URL").ok()?;
        let prefix = run_prefix();
        let opts: PgConnectOptions = base
            .parse()
            .expect("CATALYST_TEST_DATABASE_URL must be a postgres DSN");
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap_or_else(|e| {
                panic!("connecting to the postgres database of the test cluster: {e}")
            });
        sweep_dead(&admin, &prefix).await;
        let tag = tag.map(|t| format!("{t}_")).unwrap_or_default();
        let name = format!(
            "{prefix}{}_{tag}{}",
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        // PostgreSQL truncates longer identifiers, and the URL would then name
        // a database that does not exist.
        assert!(name.len() <= 63, "test database name {name} is too long");
        match schema {
            Schema::Full => create_with_schema(&admin, &name).await,
            Schema::Blank => {
                sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
                    .execute(&admin)
                    .await
                    .unwrap_or_else(|e| panic!("CREATE DATABASE {name}: {e}"));
            }
        }
        let mut url = url::Url::parse(&base).expect("CATALYST_TEST_DATABASE_URL must be a URL");
        url.set_path(&format!("/{name}"));
        Some((admin, name, url.to_string()))
    }

    /// Creates the database `name` on `admin`'s cluster holding schema.sql:
    /// a clone of the schema's template, which [`apply_schema`] builds once
    /// per cluster. Clones run concurrently, unlike applies.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn create_database_with_schema(admin: &PgPool, name: &str) {
        create_with_schema(admin, name).await;
    }

    async fn create_with_schema(admin: &PgPool, name: &str) {
        let opts = admin.connect_options();
        let mut template = TEMPLATE.get_or_init(|| ensure_template(&opts)).await;
        let rebuilt;
        let created = clone_template(admin, name, template).await;
        match created {
            Ok(()) => {}
            // Another checkout's sweep dropped it: build it again, once.
            Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("3D000") => {
                rebuilt = ensure_template(&opts).await;
                template = &rebuilt;
                clone_template(admin, name, template)
                    .await
                    .unwrap_or_else(|e| {
                        panic!("CREATE DATABASE {name} from {}: {e}", template.name)
                    });
            }
            Err(e) => panic!("CREATE DATABASE {name} from {}: {e}", template.name),
        }
        if let Err(error) = initialize_clone(admin, name, template).await {
            let cleanup = sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
            )))
            .execute(admin)
            .await;
            panic!("initializing {name}: {error}; cleanup: {cleanup:?}");
        }
    }

    async fn initialize_clone(admin: &PgPool, name: &str, template: &Template) -> sqlx::Result<()> {
        // A clone needs its own database settings and federation identity.
        for setting in &template.settings {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER DATABASE \"{name}\" SET {setting}"
            )))
            .execute(admin)
            .await?;
        }
        use sqlx::Connection;
        let opts = admin.connect_options();
        let mut conn =
            sqlx::PgConnection::connect_with(&opts.as_ref().clone().database(name)).await?;
        sqlx::query(
            "UPDATE social.fed_instance_identity SET peer_id = 'instance-' || gen_random_uuid()",
        )
        .execute(&mut conn)
        .await?;
        conn.close().await
    }

    async fn clone_template(admin: &PgPool, name: &str, template: &Template) -> sqlx::Result<()> {
        // Copying ~1,900 files does not scale past a couple of clones; more
        // only load the host's file system.
        static CLONING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        let _permit = CLONING.acquire().await.expect("never closed");
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{name}\" TEMPLATE \"{}\"{}",
            template.name, template.strategy
        )))
        .execute(admin)
        .await
        .map(drop)
    }

    /// The database `Schema::Full` databases are cloned from.
    struct Template {
        name: String,
        strategy: &'static str,
        settings: Vec<String>,
    }

    static TEMPLATE: OnceCell<Template> = OnceCell::const_new();

    const TEMPLATE_PREFIX: &str = "catalyst_tpl_";
    /// A template of another schema is dropped once it is this old.
    const STALE_TEMPLATE_SECS: i64 = 24 * 3600;

    /// `catalyst_tpl_<hash>`: a schema or step change names a new template.
    fn template_name() -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(b"catalyst-test-template-v1\0");
        hash.update(SCHEMA_SQL);
        hash.update(b"\0");
        hash.update(MIGRATIONS_SQL);
        hash.update(b"\0");
        hash.update(include_bytes!("schema_migrate.rs"));
        format!("{TEMPLATE_PREFIX}{}", &hex::encode(hash.finalize())[..16])
    }

    /// Finds or builds this schema's template. Test processes sharing the
    /// cluster race here: an advisory lock lets one build while the others
    /// wait, and the template's name exists only once it is complete.
    async fn ensure_template(opts: &PgConnectOptions) -> Template {
        use sqlx::Connection;
        let name = template_name();
        let mut conn = sqlx::PgConnection::connect_with(&opts.clone().database("postgres"))
            .await
            .unwrap_or_else(|e| {
                panic!("connecting to the postgres database of the test cluster: {e}")
            });
        let key = template_lock_key(&name).expect("generated template name");
        // Released with the connection if this process dies.
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(key)
            .execute(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("locking {name}: {e}"));
        if !template_ready(&mut conn, &name).await {
            // Remove any leftover from an interrupted sweep.
            drop_database(&mut conn, &name)
                .await
                .unwrap_or_else(|e| panic!("dropping the unfinished {name}: {e}"));
            build_template(&mut conn, opts, &name).await;
        }
        let settings: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I = %L', split_part(c, '=', 1), substr(c, strpos(c, '=') + 1)) \
             FROM pg_db_role_setting s CROSS JOIN unnest(s.setconfig) c \
             WHERE s.setrole = 0 \
               AND s.setdatabase = (SELECT oid FROM pg_database WHERE datname = $1)",
        )
        .bind(&name)
        .fetch_all(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("reading {name}'s settings: {e}"));
        assert!(!settings.is_empty(), "{name} must carry database settings");
        let used_at = chrono::Utc::now().timestamp();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "COMMENT ON DATABASE \"{name}\" IS '{used_at}'"
        )))
        .execute(&mut conn)
        .await
        .unwrap_or_else(|e| panic!("recording {name}'s use: {e}"));
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(key)
            .execute(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("unlocking {name}: {e}"));
        sweep_stale_templates(&mut conn, &name).await;
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("reading the server version: {e}"));
        conn.close().await.ok();
        Template {
            name,
            settings,
            // PostgreSQL 15+: copying the files beats WAL-logging every page.
            strategy: if version >= 150_000 {
                " STRATEGY FILE_COPY"
            } else {
                ""
            },
        }
    }

    fn template_lock_key(name: &str) -> Option<i64> {
        let hash = name.strip_prefix(TEMPLATE_PREFIX)?;
        if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(hash, 16).ok().map(u64::cast_signed)
    }

    async fn template_ready(conn: &mut sqlx::PgConnection, name: &str) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1 AND datistemplate)",
        )
        .bind(name)
        .fetch_one(conn)
        .await
        .unwrap_or_else(|e| panic!("looking up {name}: {e}"))
    }

    /// Applies schema.sql to a `<run prefix><pid>_tplbuild_*` database,
    /// swept like any scratch database of its run if this process dies, then
    /// marks it a template and renames it last.
    async fn build_template(conn: &mut sqlx::PgConnection, opts: &PgConnectOptions, name: &str) {
        let building = format!(
            "{}{}_tplbuild_{}",
            run_prefix(),
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{building}\""
        )))
        .execute(&mut *conn)
        .await
        .unwrap_or_else(|e| panic!("CREATE DATABASE {building}: {e}"));
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(
                opts.clone()
                    .database(&building)
                    .options(SESSION_OPTIONS.iter().copied()),
            )
            .await
            .unwrap_or_else(|e| panic!("connecting to {building}: {e}"));
        apply_schema(&pool)
            .await
            .unwrap_or_else(|e| panic!("applying schema.sql to {building}: {e}"));
        pool.close().await;
        let built_at = chrono::Utc::now().timestamp();
        for sql in [
            format!("ALTER DATABASE \"{building}\" WITH IS_TEMPLATE true ALLOW_CONNECTIONS false"),
            format!("COMMENT ON DATABASE \"{building}\" IS '{built_at}'"),
            format!("ALTER DATABASE \"{building}\" RENAME TO \"{name}\""),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(&mut *conn)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        eprintln!("lib tests: built the schema template {name}");
    }

    /// Drops other schemas' templates when no test process has looked them up
    /// for a day. A checkout still using one can rebuild it on its next clone.
    async fn sweep_stale_templates(conn: &mut sqlx::PgConnection, current: &str) {
        let stale: Vec<String> = sqlx::query_scalar(
            "SELECT datname FROM pg_database \
             WHERE datname LIKE 'catalyst\\_tpl\\_%' AND datname <> $1 \
               AND coalesce(substring(shobj_description(oid, 'pg_database') FROM '^[0-9]+$')::bigint, 0) \
                   < extract(epoch FROM now())::bigint - $2",
        )
        .bind(current)
        .bind(STALE_TEMPLATE_SECS)
        .fetch_all(&mut *conn)
        .await
        .unwrap_or_default();
        for name in stale {
            let Some(key) = template_lock_key(&name) else {
                continue;
            };
            let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
                .bind(key)
                .fetch_one(&mut *conn)
                .await
                .unwrap_or(false);
            if !locked {
                continue;
            }
            // The template may have been refreshed since the candidate scan.
            let still_stale: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1 \
                   AND coalesce(substring(shobj_description(oid, 'pg_database') FROM '^[0-9]+$')::bigint, 0) \
                       < extract(epoch FROM now())::bigint - $2)",
            )
            .bind(&name)
            .bind(STALE_TEMPLATE_SECS)
            .fetch_one(&mut *conn)
            .await
            .unwrap_or(false);
            if still_stale && drop_database(&mut *conn, &name).await.is_ok() {
                eprintln!("lib tests: dropped the stale schema template {name}");
            }
            let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
                .bind(key)
                .execute(&mut *conn)
                .await;
        }
    }

    /// Drops a database even if it is marked a template. An invalid database
    /// (an interrupted drop) is never one, and altering it is fatal.
    async fn drop_database(conn: &mut sqlx::PgConnection, name: &str) -> sqlx::Result<()> {
        let template: bool = sqlx::query_scalar(
            "SELECT coalesce(bool_or(datistemplate), false) FROM pg_database WHERE datname = $1",
        )
        .bind(name)
        .fetch_one(&mut *conn)
        .await?;
        if template {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "ALTER DATABASE \"{name}\" IS_TEMPLATE false"
            )))
            .execute(&mut *conn)
            .await?;
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"
        )))
        .execute(&mut *conn)
        .await?;
        Ok(())
    }

    /// Whether process `pid` still runs. `/proc` is absent on macOS. Signal
    /// zero probes existence without sending a signal; permission denied also
    /// proves that a process still exists.
    #[allow(unsafe_code, reason = "libc signal-zero probe for a process")]
    pub fn process_alive(pid: u32) -> bool {
        if pid == std::process::id() {
            return true;
        }
        #[cfg(unix)]
        {
            let Ok(pid) = libc::pid_t::try_from(pid) else {
                return false;
            };
            if pid <= 0 {
                return false;
            }
            // SAFETY: signal 0 never delivers a signal and pid is a positive process id.
            let exists = unsafe { libc::kill(pid, 0) == 0 };
            exists || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
        }
        #[cfg(not(unix))]
        {
            // Without a portable existence probe, retain a database rather than
            // forcibly dropping another test process's active database.
            true
        }
    }

    /// Drops dead-process scratch databases within the requested prefix.
    ///
    /// Liveness is the pid embedded in the database name, probed locally. This
    /// is only safe when every test process using the cluster shares this
    /// process's pid namespace (as with `tooling/dev-test.sh`); a test run in
    /// another container or host against the same cluster could have its
    /// database dropped while it is still running. In CI it holds: each job
    /// that runs these tests (Development environment's Rust shards, through
    /// `tooling/dev-test.sh`, and Message router LiveKit tests) starts its own
    /// PostgreSQL on its own runner and runs every test binary there.
    pub(super) async fn sweep_dead(admin: &PgPool, prefix: &str) {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT datname FROM pg_catalog.pg_database WHERE starts_with(datname::text, $1)",
        )
        .bind(prefix)
        .fetch_all(admin)
        .await
        .unwrap_or_default();
        for name in names {
            let Some(pid) = scoped_pid(&name, prefix) else {
                continue;
            };
            if process_alive(pid) {
                continue;
            }
            let dropped = match admin.acquire().await {
                Ok(mut conn) => drop_database(&mut conn, &name).await,
                Err(e) => Err(e),
            };
            match dropped {
                Ok(_) => eprintln!("lib tests: dropped the stale scratch database {name}"),
                Err(e) => eprintln!("lib tests: could not drop {name}: {e}"),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn stale_template_sweep_leaves_a_locked_template_alone() {
            use sqlx::Connection;
            let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
                return;
            };
            let opts = base
                .parse::<PgConnectOptions>()
                .unwrap()
                .database("postgres");
            let mut owner = sqlx::PgConnection::connect_with(&opts).await.unwrap();
            let mut sweeper = sqlx::PgConnection::connect_with(&opts).await.unwrap();
            let id = uuid::Uuid::new_v4().simple().to_string();
            let name = format!("{TEMPLATE_PREFIX}{}", &id[..16]);
            let key = template_lock_key(&name).unwrap();
            sqlx::query("SELECT pg_advisory_lock($1)")
                .bind(key)
                .execute(&mut owner)
                .await
                .unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE DATABASE \"{name}\" WITH IS_TEMPLATE true ALLOW_CONNECTIONS false"
            )))
            .execute(&mut owner)
            .await
            .unwrap();

            let current = template_name();
            sweep_stale_templates(&mut sweeper, &current).await;
            let retained = template_ready(&mut owner, &name).await;
            drop_database(&mut owner, &name).await.unwrap();
            owner.close().await.unwrap();
            assert!(retained, "the sweep must preserve a locked template");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scratch_runs_name_the_requested_scope() {
        assert_eq!(
            scratch::prefix_for_run(None),
            Ok("catalyst_test_lib_".to_string())
        );
        assert_eq!(
            scratch::prefix_for_run(Some("run42")),
            Ok("catalyst_run42_".to_string())
        );
        assert_eq!(
            scratch::prefix_for_run(Some("12345678")),
            Ok("catalyst_12345678_".to_string())
        );
    }

    #[test]
    fn scratch_runs_reject_ids_that_cannot_name_a_database() {
        for run in ["", "123456789", "run_42", "../run", "run%", "rún"] {
            assert!(scratch::prefix_for_run(Some(run)).is_err(), "{run}");
        }
    }

    #[test]
    fn scratch_runs_select_only_their_own_process_ids() {
        let prefix = "catalyst_run42_";
        assert_eq!(
            scratch::scoped_pid("catalyst_run42_4294967295_probe_abcd", prefix),
            Some(u32::MAX)
        );
        for name in [
            "catalyst_other_4294967295_probe_abcd",
            "catalyst_test_lib_4294967295_probe_abcd",
            "catalyst_run42_invalid_probe_abcd",
            "catalyst_run42_4294967295_bad\"name",
            "catalyst_run42_4294967295_bad name",
        ] {
            assert_eq!(scratch::scoped_pid(name, prefix), None, "{name}");
        }
    }

    #[tokio::test]
    async fn scratch_runs_reap_only_their_own_databases() {
        let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            return;
        };
        let options: PgConnectOptions = base.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.database("postgres"))
            .await
            .unwrap();
        let prefix = format!(
            "catalyst_{}_",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let other_prefix = format!(
            "catalyst_{}_",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let own = format!("{prefix}{}_{}", u32::MAX, uuid::Uuid::new_v4().simple());
        let other = format!(
            "{other_prefix}{}_{}",
            u32::MAX,
            uuid::Uuid::new_v4().simple()
        );
        let live = format!(
            "{prefix}{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        for name in [&own, &other, &live] {
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
                .execute(&admin)
                .await
                .unwrap();
        }
        scratch::sweep_dead(&admin, &prefix).await;
        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT datname FROM pg_database WHERE datname = ANY($1)")
                .bind(vec![own.clone(), other.clone(), live.clone()])
                .fetch_all(&admin)
                .await
                .unwrap();
        for name in [&own, &other, &live] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP DATABASE IF EXISTS \"{name}\""
            )))
            .execute(&admin)
            .await
            .unwrap();
        }
        admin.close().await;
        assert!(
            !remaining.contains(&own),
            "the requested run's stale fixture remains"
        );
        assert!(
            remaining.contains(&other),
            "the other run's fixture is retained"
        );
        assert!(
            remaining.contains(&live),
            "the live process fixture is retained"
        );
    }

    #[tokio::test]
    async fn connect_pool_refuses_verify_ca_before_connecting() {
        let err = connect_pool(
            "postgres://catalyst@127.0.0.1:1/catalyst?sslmode=verify-ca",
            &PoolSettings::default(),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, PoolError::VerifyCaUnsupported), "{err}");
    }

    #[test]
    fn url_names_root_cert_matches_every_sqlx_spelling() {
        for key in ["sslrootcert", "ssl-root-cert", "ssl-ca"] {
            let url = format!("postgres://u@h/db?sslmode=require&{key}=/ca.pem");
            assert!(url_names_root_cert(&url), "{key}");
        }
        assert!(!url_names_root_cert(
            "postgres://u@h/db?sslmode=require&sslrootcert="
        ));
        assert!(!url_names_root_cert("postgres://u@h/db?sslmode=require"));
        assert!(!url_names_root_cert("postgres://u@h/db"));
    }

    #[test]
    fn weakened_tls_settings_are_refused() {
        let err = refuse_weakened_tls(PgSslMode::Prefer, Some("required"), false).unwrap_err();
        assert!(
            matches!(&err, PoolError::UnknownPgSslMode(env) if env == "required"),
            "{err}"
        );
        let err = refuse_weakened_tls(PgSslMode::VerifyCa, None, false).unwrap_err();
        assert!(matches!(err, PoolError::VerifyCaUnsupported), "{err}");
        for mode in [PgSslMode::Prefer, PgSslMode::Require] {
            let err = refuse_weakened_tls(mode, None, true).unwrap_err();
            assert!(matches!(err, PoolError::RootCertIgnored), "{mode:?}: {err}");
        }
    }

    #[test]
    fn other_tls_settings_pass() {
        let all = [
            PgSslMode::Disable,
            PgSslMode::Allow,
            PgSslMode::Prefer,
            PgSslMode::Require,
            PgSslMode::VerifyFull,
        ];
        for mode in all {
            for env in [None, Some(""), Some("verify-full")] {
                refuse_weakened_tls(mode, env, false).unwrap();
            }
        }
        for mode in [PgSslMode::Disable, PgSslMode::Allow, PgSslMode::VerifyFull] {
            refuse_weakened_tls(mode, None, true).unwrap();
        }
    }

    #[tokio::test]
    async fn a_pool_whose_sessions_start_read_only_is_told() {
        let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            return;
        };
        let settings = PoolSettings {
            max_connections: 1,
            ..Default::default()
        };
        let writable = connect_pool(&base, &settings).await.unwrap();
        assert!(!sessions_read_only(&writable).await.unwrap());
        writable.close().await;
        let mut url = url::Url::parse(&base).unwrap();
        url.query_pairs_mut()
            .append_pair("options", "-c default_transaction_read_only=on");
        let read_only = connect_pool(url.as_str(), &settings).await.unwrap();
        assert!(sessions_read_only(&read_only).await.unwrap());
        read_only.close().await;
    }

    #[tokio::test]
    async fn isolated_pools_do_not_share_facts() {
        let Some(first) = scratch::isolated_pool(1).await else {
            return;
        };
        let second = scratch::isolated_pool(1).await.unwrap();
        sqlx::query("INSERT INTO content.system_properties(key,value) VALUES ('scratch_isolation_probe','first')")
            .execute(&first)
            .await
            .unwrap();
        let value: Option<String> = sqlx::query_scalar(
            "SELECT value FROM content.system_properties WHERE key='scratch_isolation_probe'",
        )
        .fetch_optional(&second)
        .await
        .unwrap();
        assert_eq!(value, None);
        first.close().await;
        second.close().await;
    }

    #[tokio::test]
    async fn owned_databases_are_swept_by_name_and_dropped_by_their_test() {
        let Some(blank) = scratch::OwnedDatabase::new("probe", scratch::Schema::Blank, 1).await
        else {
            return;
        };
        let full = scratch::OwnedDatabase::new("probe", scratch::Schema::Full, 1)
            .await
            .unwrap();
        let prefix = match std::env::var("CATALYST_TEST_RUN_ID") {
            Ok(run) => format!("catalyst_{run}_{}_probe_", std::process::id()),
            Err(_) => format!("catalyst_test_lib_{}_probe_", std::process::id()),
        };
        assert!(blank.name().starts_with(&prefix), "{}", blank.name());
        let schema = |pool: PgPool| async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_namespace WHERE nspname = 'meta')",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        assert!(
            !schema(blank.pool.clone()).await,
            "a blank database is empty"
        );
        assert!(schema(full.pool.clone()).await, "a full one has schema.sql");
        let observer = scratch::pool(1).await.unwrap();
        let name = blank.name().to_string();
        blank.drop().await;
        full.drop().await;
        let left: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
                .bind(&name)
                .fetch_one(&observer)
                .await
                .unwrap();
        assert!(!left, "drop removes the database");
        observer.close().await;
    }

    /// A database cloned from the schema template is what `apply_schema`
    /// makes of an empty one, settings and per-database identity included.
    #[tokio::test]
    async fn a_template_clone_matches_a_fresh_apply() {
        let Some(fresh) = scratch::OwnedDatabase::new("fresh", scratch::Schema::Blank, 1).await
        else {
            return;
        };
        apply_schema(&fresh.pool).await.unwrap();
        let clone = scratch::OwnedDatabase::new("clone", scratch::Schema::Full, 1)
            .await
            .unwrap();
        let shape = |pool: PgPool| async move {
            let mut facts: Vec<String> = sqlx::query_scalar(
                "SELECT concat_ws(' ', 'db', pg_encoding_to_char(encoding), datlocprovider, \
                        datcollate, datctype, datallowconn, datistemplate, \
                        (SELECT array_agg(c ORDER BY c) FROM pg_db_role_setting s, unnest(s.setconfig) c \
                         WHERE s.setdatabase = d.oid AND s.setrole = 0)) \
                 FROM pg_database d WHERE datname = current_database() \
                 UNION ALL SELECT 'collation ' || collname || ' ' || coalesce(collcollate, '') \
                   FROM pg_collation WHERE collname = 'en_US.utf8' \
                 UNION ALL SELECT 'extension ' || extname || ' ' || extversion FROM pg_extension \
                 UNION ALL SELECT 'schema ' || nspname || ' ' || coalesce(nspacl::text, '') \
                   FROM pg_namespace WHERE nspname !~ '^pg_' AND nspname <> 'information_schema' \
                 UNION ALL SELECT 'relation ' || c.oid::regclass::text || ' ' || c.relkind::text || ' ' \
                        || c.relpersistence::text || ' ' || coalesce(c.relacl::text, '') || ' ' \
                        || coalesce(c.reloptions::text, '') \
                   FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                   WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' \
                 UNION ALL SELECT 'constraint ' || conrelid::regclass::text || ' ' || conname || ' ' \
                        || pg_get_constraintdef(k.oid) \
                   FROM pg_constraint k JOIN pg_namespace n ON n.oid = k.connamespace \
                   WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' \
                 UNION ALL SELECT 'index ' || indexdef FROM pg_indexes \
                   WHERE schemaname !~ '^pg_' AND schemaname <> 'information_schema' \
                 UNION ALL SELECT 'function ' || p.oid::regprocedure::text || ' ' || md5(p.prosrc) \
                   FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
                   WHERE n.nspname !~ '^pg_' AND n.nspname <> 'information_schema' \
                 UNION ALL SELECT 'trigger ' || tgrelid::regclass::text || ' ' || tgname \
                   FROM pg_trigger WHERE NOT tgisinternal \
                 UNION ALL SELECT 'rows ' || table_schema || '.' || table_name || ' ' \
                        || (xpath('/row/c/text()', query_to_xml(format('SELECT count(*) AS c FROM %I.%I', \
                            table_schema, table_name), false, true, '')))[1]::text \
                   FROM information_schema.tables \
                   WHERE table_type = 'BASE TABLE' \
                     AND table_schema NOT IN ('pg_catalog', 'information_schema') \
                 UNION ALL SELECT 'step ' || step || ' ' || sha256 || ' ' || created_fresh \
                   FROM meta.schema_steps \
                 UNION ALL SELECT 'stamp ' || identity || ' ' || version FROM meta.schema",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            facts.sort();
            let peer: String =
                sqlx::query_scalar("SELECT peer_id FROM social.fed_instance_identity")
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            (facts, peer)
        };
        let (fresh_facts, fresh_peer) = shape(fresh.pool.clone()).await;
        let (clone_facts, clone_peer) = shape(clone.pool.clone()).await;
        assert!(
            fresh_facts.iter().any(|f| f.contains("TimeZone=UTC")),
            "{:?}",
            &fresh_facts[..3]
        );
        assert_eq!(clone_facts, fresh_facts);
        assert_ne!(
            clone_peer, fresh_peer,
            "each database mints its own identity"
        );
        fresh.drop().await;
        clone.drop().await;
    }

    #[tokio::test]
    async fn schema_apply_and_migrate_refuse_non_utf8_before_ddl() {
        let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            return;
        };
        let opts: PgConnectOptions = base.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("dcl_encoding_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE DATABASE \"{name}\" TEMPLATE template0 ENCODING 'LATIN1' LOCALE_PROVIDER libc LC_COLLATE 'C' LC_CTYPE 'C'"
        ))).execute(&admin).await.unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.database(&name))
            .await
            .unwrap();
        assert!(matches!(apply_schema(&pool).await,
            Err(ApplySchemaError::Encoding(EncodingError::Unsupported(ref e))) if e == "LATIN1"));
        assert!(
            matches!(schema_migrate::migrate(&pool, SCHEMA_SQL, MIGRATIONS_SQL).await,
            Err(schema_migrate::MigrateError::Encoding(EncodingError::Unsupported(ref e))) if e == "LATIN1")
        );
        let exists: bool = sqlx::query_scalar("SELECT to_regnamespace('meta') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!exists, "refusal must precede schema creation");
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }

    #[cfg(unix)]
    #[test]
    fn scratch_cleanup_distinguishes_a_live_child_from_a_reaped_process() {
        assert!(scratch::process_alive(std::process::id()));
        let mut child = std::process::Command::new("sleep")
            .arg("10")
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(scratch::process_alive(pid));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!scratch::process_alive(pid));
        assert!(!scratch::process_alive(u32::MAX));
    }

    /// Once bootstrap verified a database, any connection opened to it
    /// afterwards (a reconnect after the backends were killed, here a second
    /// pool on the same URL) re-reads meta.schema and is refused when the
    /// stamp moved: the shape of a database dropped and recreated underneath
    /// a running node.
    #[tokio::test]
    async fn a_replaced_schema_stamp_refuses_new_connections() {
        let Some(url) = scratch::url().await else {
            return;
        };
        // A database of its own: the stamp is per host:port/database and the
        // shared scratch database must keep working for the other tests.
        let opts: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let run = std::env::var("CATALYST_TEST_RUN_ID").ok();
        let prefix = scratch::prefix_for_run(run.as_deref()).unwrap();
        let name = format!(
            "{prefix}{}_stamp_{}",
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let mut own = url::Url::parse(&url).unwrap();
        own.set_path(&format!("/{name}"));
        let settings = PoolSettings {
            max_connections: 2,
            ..Default::default()
        };
        let pool = connect_pool(own.as_str(), &settings).await.unwrap();
        apply_schema(&pool).await.unwrap();
        bootstrap(&pool).await.unwrap();
        let again = connect_pool(own.as_str(), &settings)
            .await
            .expect("the same stamp connects");
        again.close().await;

        sqlx::query(
            "UPDATE meta.schema SET applied_at = applied_at + interval '1 second' WHERE id = 1",
        )
        .execute(&pool)
        .await
        .unwrap();
        // sqlx retries a failed after_connect until the acquire timeout, so
        // the caller sees the timeout and the log the refusal.
        let quick = PoolSettings {
            acquire_timeout_secs: Some(2),
            ..settings
        };
        let err = connect_pool(own.as_str(), &quick)
            .await
            .expect_err("a fresh connection must be refused");
        let text = err.to_string();
        assert!(
            text.contains("no longer matches") || text.contains("timed out"),
            "{text}"
        );

        pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{name}\" WITH (FORCE)"
        )))
        .execute(&admin)
        .await;
    }

    /// The limit is the server's own, lowered by the database's where one is set.
    #[tokio::test]
    async fn the_connection_limit_follows_the_server_and_the_database() {
        let Some(url) = scratch::url().await else {
            return;
        };
        let opts: PgConnectOptions = url.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let run = std::env::var("CATALYST_TEST_RUN_ID").ok();
        let prefix = scratch::prefix_for_run(run.as_deref()).unwrap();
        let name = format!(
            "{prefix}{}_limit_{}",
            std::process::id(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.database(&name))
            .await
            .unwrap();

        let server = connection_limit(&pool).await.unwrap();
        let max: i64 = sqlx::query_scalar("SELECT current_setting('max_connections')::bigint")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(server > 1 && i64::from(server) <= max, "{server} of {max}");

        sqlx::query(sqlx::AssertSqlSafe(format!(
            "ALTER DATABASE \"{name}\" CONNECTION LIMIT 1"
        )))
        .execute(&admin)
        .await
        .unwrap();
        assert_eq!(connection_limit(&pool).await.unwrap(), 1);

        pool.close().await;
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP DATABASE \"{name}\" WITH (FORCE)"
        )))
        .execute(&admin)
        .await;
    }

    #[test]
    fn schema_sql_stamps_the_version_this_binary_expects() {
        assert!(SCHEMA_SQL.contains("CREATE SCHEMA content"));
        assert!(SCHEMA_SQL.contains("CREATE SCHEMA meta"));
        assert!(
            SCHEMA_SQL.contains("SET timezone = "),
            "every session reads UTC timestamps"
        );
        let stamp = format!("(1, '{SCHEMA_IDENTITY}', {SCHEMA_VERSION},");
        assert!(
            SCHEMA_SQL.contains(&stamp),
            "schema.sql must insert {stamp}"
        );
    }

    /// `schema migrate --release` runs RELEASE_SQL on a database one version
    /// behind; a version bump without its own release must fail here.
    #[test]
    fn release_sql_takes_the_previous_version_to_this_one() {
        let accepts = format!("IS DISTINCT FROM {} THEN", SCHEMA_VERSION - 1);
        assert_eq!(
            RELEASE_SQL.matches(&accepts).count(),
            1,
            "the release requires the previous version"
        );
        let stamps = format!("UPDATE meta.schema SET version = {SCHEMA_VERSION},");
        assert_eq!(
            RELEASE_SQL.matches(&stamps).count(),
            1,
            "the release stamps this version"
        );
        assert!(!RELEASE_SQL.contains("BEGIN;") && !RELEASE_SQL.contains("COMMIT;"));
        assert!(
            RELEASE_SQL
                .lines()
                .all(|line| !line.trim_start().starts_with('\\')),
            "no psql meta-command reaches the migrator"
        );
    }

    #[test]
    fn schema_sql_is_the_rendering_of_every_domain_file() {
        for domain in [
            "schemas/00_content.sql",
            "schemas/10_explore.sql",
            "schemas/20_worlds.sql",
            "schemas/30_shop.sql",
            "schemas/40_social.sql",
            "schemas/50_create.sql",
        ] {
            assert!(
                SCHEMA_SQL.contains(&format!("-- ════ {domain} ════")),
                "{domain} missing from the rendering"
            );
        }
    }

    /// The four copied indexes the 2026-09-26 review found without a
    /// statement stay dropped from the rendered schema
    /// (`broker_purchases_escrow_address_idx`,
    /// `escrow_actions_escrow_address_idx`, `name_transfers_token_id_idx`,
    /// `usage_grants_urn_idx`).
    #[test]
    fn copied_indexes_without_a_statement_stay_dropped() {
        for dropped in [
            "broker_purchases_escrow_address_idx",
            "escrow_actions_escrow_address_idx",
            "name_transfers_token_id_idx",
            "usage_grants_urn_idx",
        ] {
            assert!(
                !SCHEMA_SQL.contains(dropped),
                "{dropped} serves no statement (review 2026-09-26)"
            );
        }
    }

    /// A database `schema apply` created carries every step of this binary
    /// from birth: `schema migrate` on it applies nothing, and `status` says
    /// up to date.
    #[tokio::test]
    async fn a_fresh_schema_records_only_active_steps_as_carried_from_birth() {
        let Ok(base) = std::env::var("CATALYST_TEST_DATABASE_URL") else {
            return;
        };
        // This assertion covers the entire migration ledger. Other tests add
        // synthetic steps to the shared scratch database, so UUID-scoped rows
        // there cannot isolate a freshly applied schema.
        let opts: PgConnectOptions = base.parse().unwrap();
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(opts.clone().database("postgres"))
            .await
            .unwrap();
        let name = format!("dcl_fresh_schema_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        let mut own = url::Url::parse(&base).unwrap();
        own.set_path(&format!("/{name}"));
        let pool = connect_pool(
            own.as_str(),
            &PoolSettings {
                max_connections: 1,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        apply_schema(&pool).await.unwrap();
        let steps =
            crate::schema_migrate::fresh_steps(crate::schema_migrate::parse_steps(MIGRATIONS_SQL))
                .unwrap();
        let recorded: Vec<(String, String, bool)> =
            sqlx::query_as("SELECT step, sha256, created_fresh FROM meta.schema_steps WHERE step ~ '^[0-9]{4}_' ORDER BY step")
                .fetch_all(&pool)
                .await
                .unwrap();
        let want: Vec<(String, String, bool)> = steps
            .iter()
            .map(|s| (s.name.clone(), s.sha256.clone(), true))
            .collect();
        assert_eq!(recorded, want);
        let st = crate::schema_migrate::status(&pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(st.exit_code(), 0, "{:?}", st.lines());
        pool.close().await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE \"{name}\"")))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
    }

    #[tokio::test]
    async fn onboarding_retirement_preserves_progress_until_explicit_release() {
        let Some(pool) = scratch::isolated_pool(1).await else {
            return;
        };
        let present = "SELECT to_regclass('explore_api.onboarding_checkpoints') IS NOT NULL";
        assert!(
            !sqlx::query_scalar::<_, bool>(present)
                .fetch_one(&pool)
                .await
                .unwrap(),
            "fresh databases have no checkpoint storage"
        );
        sqlx::raw_sql(include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/services/catalyst/tests/fixtures/schema/onboarding-checkpoints.sql"
        )))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(r#"INSERT INTO explore_api.onboarding_checkpoints(user_id,checkpoint,email,wallet,reached_at,metadata) VALUES('user@example.com',7,'user@example.com','0x0000000000000000000000000000000000000001',now(),'{"fixture":true}'); DELETE FROM meta.schema_steps WHERE step = '0131_onboarding_checkpoints_retired';"#)
            .execute(&pool).await.unwrap();
        let snapshot = "SELECT row_to_json(c)::text FROM explore_api.onboarding_checkpoints c";
        let before: String = sqlx::query_scalar(snapshot).fetch_one(&pool).await.unwrap();
        let release = include_str!(concat!(
            env!("DCL_ONE_ROOT"),
            "/schemas/releases/onboarding-checkpoints-retired.sql"
        ))
        .replace("\\set ON_ERROR_STOP on\n", "");
        let mut connection = pool.acquire().await.unwrap();
        let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(release.clone()))
            .execute(&mut *connection)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("migrate"));
        sqlx::query("ROLLBACK")
            .execute(&mut *connection)
            .await
            .unwrap();
        drop(connection);
        schema_migrate::migrate(&pool, SCHEMA_SQL, MIGRATIONS_SQL)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>(snapshot)
                .fetch_one(&pool)
                .await
                .unwrap(),
            before,
            "additive migration preserves every checkpoint field"
        );
        let mut connection = pool.acquire().await.unwrap();
        let refused = sqlx::raw_sql(sqlx::AssertSqlSafe(release.clone()))
            .execute(&mut *connection)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("onboarding_writers_stopped"));
        sqlx::query("ROLLBACK")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, String>(snapshot)
                .fetch_one(&mut *connection)
                .await
                .unwrap(),
            before
        );
        sqlx::query("SET catalyst.onboarding_writers_stopped = 'on'")
            .execute(&mut *connection)
            .await
            .unwrap();
        for _ in 0..2 {
            sqlx::raw_sql(sqlx::AssertSqlSafe(release.clone()))
                .execute(&mut *connection)
                .await
                .unwrap();
            assert!(
                !sqlx::query_scalar::<_, bool>(present)
                    .fetch_one(&mut *connection)
                    .await
                    .unwrap()
            );
        }
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass('social.client_events') IS NOT NULL")
                .fetch_one(&mut *connection)
                .await
                .unwrap(),
            "ordinary event storage survives"
        );
        drop(connection);
        assert!(
            schema_migrate::migrate(&pool, SCHEMA_SQL, MIGRATIONS_SQL)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !sqlx::query_scalar::<_, bool>(present)
                .fetch_one(&pool)
                .await
                .unwrap(),
            "migration never recreates retired checkpoint storage"
        );
        pool.close().await;
    }

    #[test]
    fn session_options_pin_path_and_clock() {
        assert!(SESSION_OPTIONS.contains(&("search_path", "content,meta")));
        assert!(SESSION_OPTIONS.contains(&("TimeZone", "UTC")));
    }
}
