//! Chain facts of a standard collection, read by shared SQL from the shop's
//! Polygon catalogue (`shop.collections`; never written here), and the
//! published and approved state of a builder collection derived from that
//! catalogue and the node's own publication records.
//!
//! One source serves that catalogue at a time, and which one is the shared
//! readiness rule's answer ([`crate::chain_index::catalogue`], the rule the
//! shop's gate and Social's badges follow): the collections index once the
//! operator hands it the network (`shop.collection_projection.owned_at`),
//! else the shop's `collections-mirror` job. The builder asks it for its own
//! Polygon chain ([`crate::network`]), so an index bound to another chain
//! answers nothing here.
//!
//! Every read starts from a view that only this module builds. [`for_read`]
//! answers 503, by the node's [`Clock`], while the serving source can't
//! describe the catalogue at all; its [`ReadView`] hands out the SQL that
//! fills listings and response bodies. [`for_decision`] asks the question a
//! write is allowed by ([`Purpose::Authorize`] under the index, a pass no
//! older than [`STALE_AFTER`] under the mirror); only its [`DecisionView`]
//! reaches the facts ([`collection`]) and the write guard ([`published`]),
//! which also refuse a row, or an absence, older than the bound. Under the
//! index both date from its published fold, which the rule already held
//! inside [`READY_WINDOW`](catalogue::READY_WINDOW); under the mirror, from
//! the row's own `mirrored_at` and the pass that walked past the absence.
//!
//! A view can't be built outside this module:
//!
//! ```compile_fail
//! let forged = catalyst_builder::chain_state::ReadView { source: todo!() };
//! ```
//!
//! The facts and the guard take a decision view, never a read view:
//!
//! ```no_run
//! async fn grant(conn: &mut sqlx::PgConnection) {
//!     let clock = catalyst_builder::chain_state::Clock::default();
//!     let view = catalyst_builder::chain_state::for_decision(conn, &clock, 137).await.unwrap();
//!     let _ = catalyst_builder::chain_state::collection(conn, &view, "0x").await;
//!     let _ = catalyst_builder::chain_state::published(conn, &view, uuid::Uuid::nil()).await;
//! }
//! ```
//!
//! ```compile_fail
//! async fn grant(conn: &mut sqlx::PgConnection) {
//!     let clock = catalyst_builder::chain_state::Clock::default();
//!     let view = catalyst_builder::chain_state::for_read(conn, &clock, 137).await.unwrap();
//!     let _ = catalyst_builder::chain_state::collection(conn, &view, "0x").await;
//! }
//! ```
//!
//! ```compile_fail
//! async fn guard(conn: &mut sqlx::PgConnection) {
//!     let clock = catalyst_builder::chain_state::Clock::default();
//!     let view = catalyst_builder::chain_state::for_read(conn, &clock, 137).await.unwrap();
//!     let _ = catalyst_builder::chain_state::published(conn, &view, uuid::Uuid::nil()).await;
//! }
//! ```

use std::ops::Deref;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{PgConnection, Row};

use crate::chain_index::catalogue::{
    self, NetworkState, Publication, Purpose, STATE_COLUMNS, STATE_JOINS,
};
use crate::http::ApiError;

/// How old the collections mirror's copy may be for a decision that grants
/// access or allows a write: the last complete pass, a row's own
/// `mirrored_at`, and the start of the pass an absence comes from (twice the
/// collections mirror's default period). It is the index's
/// [`READY_WINDOW`](catalogue::READY_WINDOW), so both sources let a decision
/// read the same age.
pub const STALE_AFTER: chrono::TimeDelta = catalogue::READY_WINDOW;

/// The network the builder's catalogue rows carry, Amoy's under it too
/// (`services/catalyst/docs/builder.md`, "Network").
const CATALOGUE_NETWORK: &str = "matic";

#[derive(Debug, Clone)]
struct Pass {
    completed_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    cursor: Option<String>,
}

impl Pass {
    /// When the copy last saw `contract` absent: the start of the pass in
    /// progress once its walk is past `contract`, else the start of the last
    /// complete pass, unknown while another pass has overwritten it.
    fn absent_since(&self, contract: &str) -> Option<DateTime<Utc>> {
        let started = self.started_at?;
        if started <= self.completed_at {
            return Some(started);
        }
        let walked = self
            .cursor
            .as_deref()
            .is_some_and(|cursor| contract.to_ascii_lowercase().as_str() <= cursor);
        walked.then_some(started)
    }
}

/// What serves this node's Polygon catalogue, and what it can date.
#[derive(Debug, Clone)]
enum Source {
    /// The collections mirror, by its last complete pass.
    Mirror(Pass),
    /// The collections index, by its published fold.
    Index(Publication),
}

impl Source {
    fn as_of(&self) -> DateTime<Utc> {
        match self {
            Source::Mirror(pass) => pass.completed_at,
            Source::Index(published) => published.folded_at.and_utc(),
        }
    }

    /// When this source last saw `contract` absent from the catalogue.
    fn absent_since(&self, contract: &str) -> Option<DateTime<Utc>> {
        match self {
            Source::Mirror(pass) => pass.absent_since(contract),
            Source::Index(published) => Some(published.folded_at.and_utc()),
        }
    }

    /// When this source last stood behind the row it just read: the mirror
    /// stamps every row of every pass, so the row's own `mirrored_at`; the
    /// index stamps only the rows a fold changed, so its publication.
    fn row_as_of(&self, mirrored_at: DateTime<Utc>) -> DateTime<Utc> {
        match self {
            Source::Mirror(_) => mirrored_at,
            Source::Index(published) => published.folded_at.and_utc(),
        }
    }
}

/// The serving source can describe the catalogue: enough to read derived
/// state into a listing or a response body.
#[derive(Debug, Clone)]
pub struct ReadView {
    source: Source,
    now: DateTime<Utc>,
}

/// A [`ReadView`] its source also allows a write by: the only view the facts
/// and the write guard take.
#[derive(Debug, Clone)]
pub struct DecisionView {
    read: ReadView,
}

impl Deref for DecisionView {
    type Target = ReadView;
    fn deref(&self) -> &ReadView {
        &self.read
    }
}

/// One collection as the copy holds it. Addresses are lowercase;
/// `reviewed_at` is the subgraph's unix seconds; `mirrored_at` is when the
/// copy last wrote the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionFacts {
    pub is_approved: bool,
    pub creator: String,
    pub owner: String,
    pub managers: Vec<String>,
    pub minters: Vec<String>,
    pub reviewed_at: i64,
    pub mirrored_at: DateTime<Utc>,
}

macro_rules! copy_row_of_c {
    () => {
        "shop.collections chain WHERE chain.network = 'matic' \
         AND chain.contract_address = lower(c.contract_address)"
    };
}

macro_rules! own_records {
    () => {
        "EXISTS (SELECT 1 FROM builder.collection_publications receipt \
         WHERE receipt.collection_id = c.id AND receipt.status = 'published') \
         OR EXISTS (SELECT 1 FROM builder.items minted \
         WHERE minted.collection_id = c.id AND minted.blockchain_item_id IS NOT NULL) \
         OR EXISTS (SELECT 1 FROM builder.items curated_item \
         JOIN builder.item_curations curated ON curated.item_id = curated_item.id \
         WHERE curated_item.collection_id = c.id)"
    };
}

macro_rules! chain_join {
    () => {
        "LEFT JOIN shop.collections chain \
         ON chain.network = 'matic' AND chain.contract_address = lower(c.contract_address)"
    };
}

const CHAIN_JOIN: &str = chain_join!();
const FROM_COLLECTIONS: &str = concat!("builder.collections c ", chain_join!());
const PUBLISHED: &str = concat!(
    "(chain.contract_address IS NOT NULL OR ",
    own_records!(),
    ")"
);
const APPROVED: &str = "COALESCE(chain.is_approved, false)";
const PUBLISHED_SUBQUERY: &str = concat!(
    "(EXISTS (SELECT 1 FROM ",
    copy_row_of_c!(),
    ") OR ",
    own_records!(),
    ")"
);

impl ReadView {
    /// What the serving source's answer dates from: the mirror's last
    /// complete pass, or the index's published fold.
    pub fn as_of(&self) -> DateTime<Utc> {
        self.source.as_of()
    }

    /// The `FROM` items the next two expressions need: `builder.collections
    /// c` with the copy joined once as `chain`.
    pub fn collections(&self) -> &'static str {
        FROM_COLLECTIONS
    }

    /// The copy joined once as `chain` to a `FROM` item aliased `c` that has
    /// `builder.collections`' columns.
    pub fn chain_join(&self) -> &'static str {
        CHAIN_JOIN
    }

    /// A boolean over [`Self::collections`]: the collection is published (the
    /// copy holds its contract, or the node holds its verified receipt, an
    /// item's on-chain id or an item curation,
    /// [`crate::curation::COLLECTION_ITEMS_CURATED`]).
    pub fn published(&self) -> &'static str {
        PUBLISHED
    }

    /// A boolean over [`Self::collections`]: the copy holds the contract as
    /// approved. A linked collection, which has no contract, is never
    /// approved here.
    pub fn approved(&self) -> &'static str {
        APPROVED
    }

    /// [`Self::published`] over `builder.collections c` alone, for a
    /// statement that can't join the copy.
    pub fn published_subquery(&self) -> &'static str {
        PUBLISHED_SUBQUERY
    }
}

/// [`ReadView::chain_join`] and [`ReadView::published`] without a view, for
/// a grant that only "published" opens: the copy never deletes a collection,
/// so a row of any age shows it on chain, and a stale copy, or one without a
/// complete pass, can only leave a collection the node holds no record of
/// unpublished a while longer.
pub(crate) fn published_by_any_pass() -> (&'static str, &'static str) {
    (CHAIN_JOIN, PUBLISHED)
}

/// What the serving source can tell, logged when it changes. Every line
/// names the source that serves this node's Polygon catalogue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Condition<'a> {
    Fresh,
    NoPass,
    Stale,
    Published,
    CannotTell(&'a str),
}

impl Condition<'_> {
    const fn key(self) -> u8 {
        match self {
            Condition::Fresh => 0,
            Condition::NoPass => 1,
            Condition::Stale => 2,
            Condition::Published => 3,
            Condition::CannotTell(_) => 4,
        }
    }
}

/// The last [`Condition`] logged, so a log line marks each change and no
/// caller can repeat it.
#[derive(Default)]
pub(crate) struct ConditionLog(AtomicU8);

impl ConditionLog {
    pub(crate) fn changed(&self, condition: Condition<'_>) -> bool {
        self.0.swap(condition.key(), Ordering::Relaxed) != condition.key()
    }
}

/// The node's clock the copy's age is read by, and the condition of the
/// copy it last logged.
pub struct Clock {
    /// The node's clock.
    pub now: fn() -> DateTime<Utc>,
    logged: ConditionLog,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            now: Utc::now,
            logged: ConditionLog::default(),
        }
    }
}

fn note(clock: &Clock, condition: Condition<'_>) {
    if !clock.logged.changed(condition) {
        return;
    }
    match condition {
        Condition::Fresh => tracing::info!(
            "builder chain state: the collections mirror serves the Polygon catalogue and its copy is fresh"
        ),
        Condition::Published => tracing::info!(
            "builder chain state: the collections index serves the Polygon catalogue at its published fold"
        ),
        Condition::NoPass => tracing::warn!(
            "builder chain state: the collections mirror serves the Polygon catalogue and shop.mirror_state has no \
             complete pass of it on matic; builder routes that read published or approved state answer 503. Run the \
             collections mirror (MARKETPLACE_MIRRORS_ENABLED=true, MATIC_COLLECTIONS_SUBGRAPH_URL) on this database, \
             or hand matic to the collections index (MARKETPLACE_COLLECTIONS_INDEX_OWNS)"
        ),
        Condition::Stale => tracing::warn!(
            "builder chain state: the collections mirror serves the Polygon catalogue and its last complete pass on \
             matic is older than 30 minutes; builder writes and access-deciding reads (but an owner's or provider manager's draft, by id) answer 503 until the next pass. Check the collections \
             mirror (MARKETPLACE_MIRRORS_ENABLED, MATIC_COLLECTIONS_SUBGRAPH_URL, MARKETPLACE_MIRROR_INTERVAL_SECS) \
             and shop.mirror_state.last_error"
        ),
        Condition::CannotTell(why) => tracing::warn!(
            "builder chain state: the collections index serves the Polygon catalogue and cannot answer: {why}. \
             Builder routes that read published or approved state answer 503 until it can"
        ),
    }
}

fn unavailable() -> ApiError {
    ApiError::service_unavailable("Chain state is not available yet. Try again later.")
}

fn too_old(now: DateTime<Utc>, at: DateTime<Utc>) -> bool {
    now - at > STALE_AFTER
}

/// The shared readiness columns of the builder's network, with the two
/// mirror-pass columns they leave out, so one snapshot decides both.
static STATE_SQL: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT {STATE_COLUMNS}, st_mc.pass_started_at, st_mc.cursor_id \
         FROM (SELECT $1::text AS network) AS n {}",
        *STATE_JOINS
    )
});

/// What serves the catalogue of the builder's Polygon `chain` at `now`, for
/// a read that answers `purpose`; 503 while it can't.
async fn serving(
    conn: &mut PgConnection,
    clock: &Clock,
    chain: i64,
    now: DateTime<Utc>,
    purpose: Purpose,
) -> Result<Source, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(STATE_SQL.as_str()))
        .bind(CATALOGUE_NETWORK)
        .fetch_one(conn)
        .await?;
    let state = NetworkState::from_row(&row)?;
    match state.owned_verdict(chain, purpose, now) {
        Some(Ok(published)) => {
            note(clock, Condition::Published);
            Ok(Source::Index(published))
        }
        Some(Err(why)) => {
            note(clock, Condition::CannotTell(&why));
            Err(unavailable())
        }
        None => {
            let Some(completed) = state.collections_pass else {
                note(clock, Condition::NoPass);
                return Err(unavailable());
            };
            let pass = Pass {
                completed_at: completed.and_utc(),
                started_at: row
                    .try_get::<Option<NaiveDateTime>, _>("pass_started_at")?
                    .map(|started| started.and_utc()),
                cursor: row.try_get("cursor_id")?,
            };
            note(
                clock,
                if too_old(now, pass.completed_at) {
                    Condition::Stale
                } else {
                    Condition::Fresh
                },
            );
            Ok(Source::Mirror(pass))
        }
    }
}

/// A view for a read; 503 while the serving source can't describe the
/// catalogue.
pub async fn for_read(
    conn: &mut PgConnection,
    clock: &Clock,
    chain: i64,
) -> Result<ReadView, ApiError> {
    let now = (clock.now)();
    let source = serving(conn, clock, chain, now, Purpose::Describe).await?;
    Ok(ReadView { source, now })
}

/// Admit the catalogue and return its transaction for the rows that decision covers.
pub(crate) async fn read_catalogue(
    pool: &sqlx::PgPool,
    clock: &Clock,
    chain: i64,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, ReadView), ApiError> {
    let mut tx = catalogue::read_snapshot(pool).await?;
    let view = for_read(&mut tx, clock, chain).await?;
    Ok((tx, view))
}

/// Whether the catalogue holds `contract` on Polygon, by an answer of any
/// age: for a read whose answer that fact alone decides.
pub async fn holds(
    conn: &mut PgConnection,
    _view: &ReadView,
    contract: &str,
) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.collections WHERE network = 'matic' AND contract_address = lower($1))",
    )
    .bind(contract)
    .fetch_one(conn)
    .await?)
}

/// The published fold of the collections index when it serves the
/// catalogue of the builder's Polygon `chain`, for a listing read from the
/// index's own log beside the catalogue's rows; `None` while the
/// collections mirror serves it or the index cannot answer, as the
/// listing's own snapshot sees it. Its publication is read for
/// [`Purpose::Describe`], so one of any age serves; what refuses is an
/// index that cannot describe the catalogue (another chain, quarantined,
/// diverged, not caught up, no published fold), which the condition log
/// names, and a failed read, which this logs.
pub async fn index_fold(conn: &mut PgConnection, clock: &Clock, chain: i64) -> Option<i64> {
    let now = (clock.now)();
    match serving(conn, clock, chain, now, Purpose::Describe).await {
        Ok(Source::Index(published)) => Some(published.folded_block),
        Ok(Source::Mirror(_)) => None,
        Err(error) => {
            if matches!(error, ApiError::Database(_)) {
                tracing::error!(
                    %error,
                    "builder chain state: the readiness read of the Polygon catalogue failed; \
                     a listing that needs the published fold answers without it"
                );
            }
            None
        }
    }
}

/// A view for a decision; 503 also while the mirror's last pass is stale or
/// the index has walked catalogue events past the fold it published.
pub async fn for_decision(
    conn: &mut PgConnection,
    clock: &Clock,
    chain: i64,
) -> Result<DecisionView, ApiError> {
    let now = (clock.now)();
    let source = serving(conn, clock, chain, now, Purpose::Authorize).await?;
    if matches!(&source, Source::Mirror(pass) if too_old(now, pass.completed_at)) {
        return Err(unavailable());
    }
    Ok(DecisionView {
        read: ReadView { source, now },
    })
}

fn absence(view: &DecisionView, contract: &str) -> Result<(), ApiError> {
    match view.source.absent_since(contract) {
        Some(since) if !too_old(view.now, since) => Ok(()),
        _ => Err(unavailable()),
    }
}

#[derive(sqlx::FromRow)]
struct FactsRow {
    is_approved: bool,
    creator: String,
    owner: String,
    managers: Vec<String>,
    minters: Vec<String>,
    reviewed_at: i64,
    mirrored_at: NaiveDateTime,
}

fn lowercase(addresses: Vec<String>) -> Vec<String> {
    addresses
        .into_iter()
        .map(|a| a.to_ascii_lowercase())
        .collect()
}

/// The catalogue's row for `contract` on Polygon; `None` is "not on chain".
/// 503 when the row, or the absence, dates from more than [`STALE_AFTER`]
/// ago by its source's reckoning.
pub async fn collection(
    conn: &mut PgConnection,
    view: &DecisionView,
    contract: &str,
) -> Result<Option<CollectionFacts>, ApiError> {
    let row: Option<FactsRow> = sqlx::query_as(
        "SELECT is_approved, creator, owner, managers, minters, reviewed_at, mirrored_at \
         FROM shop.collections WHERE network = 'matic' AND contract_address = lower($1)",
    )
    .bind(contract)
    .fetch_optional(conn)
    .await?;
    let Some(r) = row else {
        absence(view, contract)?;
        return Ok(None);
    };
    let mirrored_at = r.mirrored_at.and_utc();
    if too_old(view.now, view.source.row_as_of(mirrored_at)) {
        return Err(unavailable());
    }
    Ok(Some(CollectionFacts {
        is_approved: r.is_approved,
        creator: r.creator.to_ascii_lowercase(),
        owner: r.owner.to_ascii_lowercase(),
        managers: lowercase(r.managers),
        minters: lowercase(r.minters),
        reviewed_at: r.reviewed_at,
        mirrored_at,
    }))
}

/// Whether the builder collection `id` is published, for a guard; `false`
/// when no such row exists. A collection the catalogue doesn't hold yet
/// answers 503 when that absence is older than [`STALE_AFTER`].
pub async fn published(
    conn: &mut PgConnection,
    view: &DecisionView,
    id: uuid::Uuid,
) -> Result<bool, ApiError> {
    let row: Option<(Option<String>, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT c.contract_address, {PUBLISHED} FROM {FROM_COLLECTIONS} WHERE c.id = $1"
    )))
    .bind(id)
    .fetch_optional(conn)
    .await?;
    match row {
        None => Ok(false),
        Some((_, true)) => Ok(true),
        Some((None, false)) => Ok(false),
        Some((Some(contract), false)) => absence(view, &contract).map(|()| false),
    }
}
