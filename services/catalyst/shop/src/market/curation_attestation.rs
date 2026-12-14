//! The repair of pre-upgrade curation history (#2806).
//!
//! The collections walk writes each `SetApproved` and `RescueItem` event's
//! `shop.collection_event_tx` row from the log it read the event from. An
//! event stored before that table existed has no row, so its collection's
//! curations read as unknown ([`curations::curations`]). Nothing stored names
//! the block the walk saw for such an event, so this repair takes its
//! evidence from two independent stacks and writes a row only where they
//! agree, under this trust assumption: the configured collections subgraph
//! is an independent, correctly indexed view of the same Polygon deployment.
//!
//! - **Attest.** The subgraph's `Curation` names the transaction and the
//!   curator of a candidate event. Every page, with its `_meta`, is read at
//!   one finalized block the walk retained (a `shop.chain_checkpoint` of the
//!   collections walk, the newest the subgraph serves, found by a search that
//!   resumes across attempts), of one deployment, without indexing errors. A
//!   curation matches a candidate with no row by collection, log index and
//!   block time; its id, its hash field and its approval must agree with the
//!   event. Two candidates for one curation, or none, are no match.
//! - **Read whole or not at all.** A page must be a list of curations in
//!   increasing id order past the scan's position. A curation that cannot
//!   be read (its collection or curator no address, say) but whose id names
//!   an event disputes that event, quoted up to 200 characters; one that
//!   names none makes the page unreadable: the scan keeps its position and
//!   backs off.
//! - **Covered by the whole view.** A scan's candidates are those owed
//!   when it was pinned, as they were then ([`checked_identity`]), at or
//!   below its block (`shop.curation_attestation_covered`), and still owed
//!   so by every attempt of the scan: an attempt drops the coverage of each
//!   one it does not owe as pinned (resolved, out of the candidates rule
//!   for now, changed, or gone) before it reads any page. So every page the
//!   scan reads is matched against each candidate still covered, and only
//!   for these can it tell a unique curation, or none. Every write for an
//!   event (its row, a negative's included, a dispute, a deferral, its
//!   staging, its kept log) requires, in its own statement, the scan's
//!   coverage of it as it was judged. Any other event (stored or changed
//!   since the pin, or dropped) may have its curation on a page read
//!   without it: the scan neither stages, confirms nor checks it as a
//!   negative, and once the scan is done, the next one, pinned for it,
//!   does.
//! - **Unique across the view.** Every page is staged first
//!   (`shop.curation_attestation_staged`), with no RPC and no row written;
//!   only once the whole pinned view is read is an event attested by one
//!   curation confirmed, and one attested by more becomes one disagreement.
//! - **Confirm.** The walk's RPC must show, at the event's block and log
//!   index, a log from the event's collection, of its kind, decoding to the
//!   stored event, with the attested hash; the transaction at that log's
//!   position must carry that hash, and the curator it gives
//!   ([`curations::committee_call`]) must be the attested one. A staged
//!   curation is used only for the event it matched: the same block time
//!   and approval.
//! - **Negatives.** A candidate whose transaction calls no committee function
//!   has no `Curation`. For those left after a full scan, the subgraph's own
//!   `_meta` at the event's height, of the pinned deployment and without
//!   indexing errors, must name the RPC log's block hash (kept for the scan
//!   once proven). A query of several heights the subgraph refuses proves
//!   none: the round is halved, and kept so, until a refused height is asked
//!   alone, and that height's events wait their own backoff, unknown, while
//!   the rest go on (unless every height an attempt asked alone was refused
//!   and the subgraph has proven none of the scan's, an outage, which backs
//!   the repair off). The event and its transaction are then confirmed as
//!   above. Only a well-formed transaction calling no committee function is
//!   resolved with no curator; a committee call, whether the rule can read
//!   its curator or not, contradicts the subgraph, and an answer not
//!   well-formed proves nothing.
//! - **Fail closed.** Any disagreement or ambiguity writes no row; it is
//!   recorded in `shop.curation_disagreement` with the reason (both
//!   observations, or which one is missing), counted and logged. Neither side
//!   is ever taken alone. The next scan reads a disputed event again; its
//!   row and the clearing of its dispute are one write.
//! - **Missing evidence is no disagreement.** An event whose evidence a
//!   request did not give (no log at all for its block included) is
//!   deferred on its own backoff
//!   (`shop.curation_attestation_retry`), so it holds back no other. A
//!   block the chain answers with no log at all [`ABSENT_AFTER`] reads in a
//!   row (a run of empty answers alone, `shop.curation_attestation_absent`:
//!   any other outcome of a read ends it) is a `missing:` disagreement, read
//!   again by the next scan.
//! - **Atomic and fenced.** An attempt reads its candidates and the walk on
//!   one snapshot, and pins only on that walk. A scan belongs to the walk it
//!   was pinned on (its owner generation and epoch): once the walk moves, a
//!   new scan is pinned; so is an unfinished one after three failed
//!   attempts in a row (a pin the subgraph no longer serves). A scan
//!   pinned above the finalized height an attempt is given waits.
//!   Every write locks the scan, then takes the walk's reads lock, shared (a
//!   rewind holds it exclusive), and requires both unmoved, and a row
//!   requires its stored event to still be the one confirmed, block time
//!   included. The scheduling state (the search mark, a pin, the backoff)
//!   is written only while the walk and the scan id the attempt started
//!   from stand, so a superseded attempt leaves its successor's alone. No provisional row ever exists for another resolver to
//!   finish.
//! - **Bounded and local.** Each gate attempt spends at most
//!   [`ATTEST_BUDGET`], its database waits included (each transaction's
//!   `lock_timeout` and `statement_timeout` end by the deadline); a failure
//!   backs the repair off on its own (`retry_after`), and the walk goes on
//!   publishing. Its network calls stop a fifth of the budget early, so
//!   every round they complete is saved, and each is capped at half the
//!   budget, so that window always fits one. What each completed call read
//!   is kept for the next attempt to resume from, under the same fences:
//!   the pin search's mark, a negative's proven height, and an event's
//!   checked log position (`shop.curation_attestation_log`), bound to the
//!   candidate it was checked against ([`checked_identity`]): written only
//!   while the stored event is that candidate, used only for the hash the
//!   candidate must carry, required as it is, for the very candidate
//!   confirmed, by the statement that writes a row from it (dropped, and
//!   read again, when it does not match), and forgotten once its position
//!   holds another transaction, or none. A single request goes plain, no
//!   send carries more requests than the round's size, an endpoint seen to
//!   refuse arrays gets plain requests only, and a round a slow endpoint
//!   cut with nothing settled is halved for the next. An attempt within a
//!   minute of one that found nothing to do (nothing owed, or a finished scan
//!   with nothing waiting and every owed candidate accounted for) reads no
//!   candidate ([`idle`]); debt a finished scan did not cover gets a new
//!   scan.
//!
//! The fallback, if this assumption is ever refused, is proving each log
//! against Polygon's checkpoints on Ethereum (a Merkle proof of the block in
//! its checkpoint, then receipt and transaction trie proofs).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

// Tokio's clock, the one its timeouts read: the system clock outside tests,
// so a paused test clock drives every deadline and cap here alike.
use tokio::time::Instant;

use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Row};

use super::chain_walk::ChainNet;
use super::collections_index::{
    CollectionEvent, READS_LOCK, Reply, curation_envelopes, decode_curation_log, hex_field,
    is_tx_hash, reads_token, tx_kind_topic,
};
use crate::chain_index::ChainIndex;
use crate::chain_index::curations::{self, Candidate, Committee};
use crate::chain_index::rpc::{Rpc, RpcLog};

/// The share of a gate attempt the repair may take.
pub const ATTEST_BUDGET: Duration = Duration::from_secs(10);

/// Curations per subgraph page.
const PAGE: i64 = 1000;

/// Events confirmed per round of the confirmation (blocks per round of the
/// negatives check), at most. The round in use (`confirm_chunk`) halves
/// after a round whose network calls ran out of time with nothing settled,
/// and doubles back after a whole round read in time.
const CONFIRM_CHUNK: i64 = 100;

/// Failed attempts in a row after which an unfinished scan is pinned again:
/// its pin may be one the subgraph no longer serves.
const REPIN_AFTER_FAILURES: i32 = 3;

/// Subgraph reads a pin makes per attempt, at most.
const PIN_CANDIDATES: i64 = 4;

/// The subgraph's `_meta` at a block hash.
const META_AT_HASH: &str = "query($h: Bytes!) { _meta(block: { hash: $h }) { deployment hasIndexingErrors block { number hash } } }";

/// Blocks per subgraph `_meta` batch of the negatives check.
const META_BATCH: usize = 50;

/// A finished scan is started again, at a newer pin, at most this often while
/// candidates still have no row: counted from its negatives check, or from
/// its end while some negative was never proven, so a disputed event is
/// always read again.
const RESCAN_AFTER: Duration = Duration::from_secs(24 * 3600);

/// Reads in a row after which an event whose block the chain answers with no
/// log at all is a `missing:` disagreement, not evidence missing: with the
/// deferral's backoff between them (30 seconds, doubling, at most an hour),
/// about three hours of the chain not having it. A backend that lags that
/// long, or has pruned the block, is reported too; the next scan reads the
/// event again.
const ABSENT_AFTER: i32 = 10;

/// One page of the pinned view, with its `_meta`.
const PAGE_QUERY: &str = "query($h: Bytes!, $last: ID!, $n: Int!) { \
       _meta(block: { hash: $h }) { deployment hasIndexingErrors block { number hash } } \
       curations(first: $n, block: { hash: $h }, where: { id_gt: $last }, orderBy: id, orderDirection: asc) { \
         id txHash isApproved timestamp curator { id } collection { id } } }";

type Tx = sqlx::Transaction<'static, sqlx::Postgres>;

/// The stored event `e` is the candidate the confirmation compared, `u`:
/// every field its log is checked against ([`log_of_candidate`]), and its
/// block time.
macro_rules! same_event {
    () => {
        "e.block_time = u.bt AND e.kind = u.k AND e.contract_address = u.c \
         AND e.item_id IS NOT DISTINCT FROM u.i::numeric AND e.flag IS NOT DISTINCT FROM u.f \
         AND e.content_hash IS NOT DISTINCT FROM u.ch AND e.metadata IS NOT DISTINCT FROM u.m"
    };
}

/// The write's candidate `u` (`u.b`, `u.l`, its checked identity `u.d`) is
/// covered by the scan (placeholder `$scan`) as it was judged
/// ([`covered`]). Every write for an event carries it, in its own statement.
macro_rules! covered_as_judged {
    ($scan:literal) => {
        concat!(
            "EXISTS (SELECT 1 FROM shop.curation_attestation_covered v WHERE v.network = $1 AND v.scan_id = ",
            $scan,
            " AND v.block_number = u.b AND v.log_index = u.l AND v.event_digest = u.d)"
        )
    };
}

/// The scan (placeholder `$scan`) has not disputed the write's candidate
/// `u`: within a scan a dispute is final.
macro_rules! not_disputed_by {
    ($scan:literal) => {
        concat!(
            "NOT EXISTS (SELECT 1 FROM shop.curation_disagreement s WHERE s.network = $1 AND s.scan_id = ",
            $scan,
            " AND s.block_number = u.b AND s.log_index = u.l)"
        )
    };
}

/// The write's candidate `u` has no row: a row stands, as a dispute does.
macro_rules! without_row {
    () => {
        "NOT EXISTS (SELECT 1 FROM shop.collection_event_tx x WHERE x.network = $1 AND x.block_number = u.b AND x.log_index = u.l)"
    };
}

/// Whether any of the candidates at positions `$2`/`$3`, with checked
/// identities `$5`, has no row and is unaccounted for by scan `$4`: not
/// covered by it as it is ([`covered`]), or covered but neither staged,
/// disputed by it nor deferred. `$1` is the network. A finished scan with
/// its negatives checked accounts for all it covered; any other candidate is
/// debt it did not cover (stored or changed since its pin, or newly
/// finalized), which only a new scan can read.
const UNACCOUNTED: &str = "SELECT EXISTS (SELECT 1 FROM UNNEST($2::bigint[], $3::int[], $5::text[]) AS o(b, l, d) \
     WHERE NOT EXISTS (SELECT 1 FROM shop.collection_event_tx x \
                       WHERE x.network = $1 AND x.block_number = o.b AND x.log_index = o.l) \
       AND (NOT EXISTS (SELECT 1 FROM shop.curation_attestation_covered v \
                        WHERE v.network = $1 AND v.scan_id = $4 AND v.block_number = o.b \
                          AND v.log_index = o.l AND v.event_digest = o.d) \
            OR (NOT EXISTS (SELECT 1 FROM shop.curation_attestation_staged s \
                            WHERE s.network = $1 AND s.block_number = o.b AND s.log_index = o.l) \
                AND NOT EXISTS (SELECT 1 FROM shop.curation_disagreement d \
                                WHERE d.network = $1 AND d.block_number = o.b AND d.log_index = o.l AND d.scan_id = $4) \
                AND NOT EXISTS (SELECT 1 FROM shop.curation_attestation_retry r \
                                WHERE r.network = $1 AND r.block_number = o.b AND r.log_index = o.l))))";

/// Whether scan `scan_id` leaves any of the candidates `owed` unaccounted
/// for ([`UNACCOUNTED`]).
async fn unaccounted(
    conn: &mut PgConnection,
    owed: &[Candidate],
    scan_id: i64,
) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar(UNACCOUNTED)
        .bind(ChainNet::Matic.db_name())
        .bind(owed.iter().map(|c| c.block_number).collect::<Vec<_>>())
        .bind(owed.iter().map(|c| c.log_index).collect::<Vec<_>>())
        .bind(scan_id)
        .bind(owed.iter().map(checked_identity).collect::<Vec<_>>())
        .fetch_one(conn)
        .await?)
}

/// The checked identity of a candidate: a digest (keccak-256) of its
/// position and every field its log is checked against
/// ([`log_of_candidate`]), block time included. Kept log evidence names the
/// identity of the candidate it was checked against, and a row is written
/// from it only for a candidate with the same one, in the statement that
/// writes the row ([`save`]).
pub(super) fn checked_identity(c: &Candidate) -> String {
    let fields = json!([
        c.block_number,
        c.log_index,
        c.block_time,
        c.kind,
        c.collection,
        c.item_id,
        c.flag,
        c.content_hash,
        c.metadata
    ]);
    format!(
        "0x{:x}",
        alloy_primitives::keccak256(fields.to_string().as_bytes())
    )
}

/// The collections subgraph the repair reads.
#[derive(Clone, Copy)]
pub struct Graph<'a> {
    pub index: &'a ChainIndex,
    pub url: &'a str,
}

/// What one attempt did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attested {
    pub pages: usize,
    pub confirmed: usize,
    pub negatives: usize,
    pub disagreed: usize,
}

/// The scan: its id (raised by every pin), the walk it was pinned on (owner
/// generation, epoch), its pin, and its progress.
#[derive(Clone, Debug)]
struct Scan {
    id: i64,
    walk: (i64, i64),
    deployment: String,
    block_number: i64,
    block_hash: String,
    last_id: String,
    finished: bool,
    negatives_done: bool,
}

/// What the confirmation of one candidate gave.
#[derive(Clone, Debug, PartialEq)]
enum Verdict {
    /// Both stacks agree: the row to write. `from_kept` when the log's part
    /// came from kept evidence, which the write then requires as it is.
    Confirmed {
        tx_hash: String,
        tx_index: i32,
        curator: Option<String>,
        from_kept: bool,
    },
    /// They disagree, or leave it ambiguous: why, with what each gave.
    Disagreed(String),
    /// Evidence missing: a request failed, or answered without what the
    /// check needs. The event is deferred on its own backoff.
    Unsettled,
    /// The chain answered no log at all for the event's block (its
    /// collections). A backend that lags or has pruned the block answers so
    /// too, so it is evidence missing, deferred as [`Verdict::Unsettled`] is,
    /// and counted in a run of its own (`shop.curation_attestation_absent`),
    /// until the [`ABSENT_AFTER`]th in a row, which [`save`] records as a
    /// disagreement instead, from the count it writes.
    Absent,
    /// Not read: the attempt's budget ran out first.
    Untried,
}

/// The repair's database within one attempt: every transaction it opens
/// ends its statements and its lock waits by the attempt's deadline, so an
/// attempt cut short leaves no statement waiting behind it either. Its
/// network calls stop at `calls_end`, a fifth of the budget earlier, so what
/// they read is saved before the deadline, and each RPC request waits
/// `call_cap` (half the budget, as each subgraph read) at most: one cut
/// short by `calls_end` first was not tried, one past `call_cap` failed.
#[derive(Clone, Copy)]
struct Db<'a> {
    pool: &'a PgPool,
    deadline: Instant,
    calls_end: Instant,
    call_cap: Duration,
}

impl Db<'_> {
    async fn begin(&self) -> anyhow::Result<Tx> {
        self.open(false).await
    }

    /// A read-only transaction on one snapshot (repeatable read).
    async fn snapshot(&self) -> anyhow::Result<Tx> {
        self.open(true).await
    }

    async fn open(&self, snapshot: bool) -> anyhow::Result<Tx> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(OutOfBudget.into());
        }
        let mut tx = self.pool.begin().await?;
        if snapshot {
            sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await?;
        }
        bound_by(&mut tx, self.deadline).await?;
        Ok(tx)
    }
}

pub(super) use crate::shared::postgres::bound_statement as bound;

/// [`bound`] by a deadline on this module's clock. The server's timeouts run
/// on real time, which Tokio's clock is outside tests.
async fn bound_by(conn: &mut PgConnection, deadline: Instant) -> sqlx::Result<()> {
    bound(conn, deadline.into_std()).await
}

/// Runs the repair for one gate attempt ([`ATTEST_BUDGET`]) on the Polygon
/// catalogue at or below the finalized block `finalized`. A no-op without a
/// subgraph (`graph` `None`), while backed off, or once no candidate lacks a
/// row.
pub async fn attest(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    graph: Option<Graph<'_>>,
    finalized: u64,
) -> anyhow::Result<Attested> {
    attest_within(pool, rpc, graph, finalized, ATTEST_BUDGET, PAGE, usize::MAX).await
}

pub(super) async fn attest_within(
    pool: &PgPool,
    rpc: &Rpc<'_>,
    graph: Option<Graph<'_>>,
    finalized: u64,
    budget: Duration,
    page: i64,
    max_pages: usize,
) -> anyhow::Result<Attested> {
    let mut done = Attested::default();
    let Some(graph) = graph else {
        return Ok(done);
    };
    let finalized = i64::try_from(finalized)?;
    let now = Instant::now();
    let db = Db {
        pool,
        deadline: now + budget,
        calls_end: now + budget - budget / 5,
        call_cap: budget / 2,
    };
    let graph = Budgeted {
        graph,
        deadline: db.calls_end,
        cap: budget / 2,
    };
    // The whole attempt, its SQL and its bookkeeping included, ends by the
    // deadline: the gate awaits it before the walk's own pass. A transaction
    // cut short is rolled back as its connection returns to the pool.
    let attempt = tokio::time::timeout(budget, async {
        let (backed_off, scan_before) = backed_off(db).await?;
        if backed_off {
            return Ok(());
        }
        let mut seen = None;
        let result = run(
            db, rpc, graph, finalized, page, max_pages, &mut done, &mut seen,
        )
        .await;
        settle(db, result, seen, scan_before).await
    })
    .await;
    match attempt {
        Ok(Err(e)) if !out_of_budget(&e) => Err(e),
        _ => Ok(done),
    }
}

/// The subgraph answered a query with GraphQL errors: it refused it (a
/// block it does not serve, say), as opposed to failing to answer.
#[derive(Debug, thiserror::Error)]
#[error("subgraph: {0}")]
struct GraphRefused(String);

/// The attempt ran out of its budget: not a failure of either source, so
/// the repair does not back off for it.
#[derive(Debug, thiserror::Error)]
#[error("the curation repair's budget ran out")]
struct OutOfBudget;

/// Whether `e` is the budget running out: [`OutOfBudget`], or a statement or
/// a lock wait the attempt's own timeouts cut short.
fn out_of_budget(e: &anyhow::Error) -> bool {
    e.is::<OutOfBudget>()
        || e.chain().any(|cause| {
            cause
                .downcast_ref::<sqlx::Error>()
                .and_then(sqlx::Error::as_database_error)
                .and_then(|d| d.code())
                .is_some_and(|code| code == "55P03" || code == "57014")
        })
}

/// Whether the repair is backed off, and its scan id as the attempt begins
/// (0 before any pin, or no row): what a failure before the attempt sees
/// anything else is fenced on ([`settle`]).
async fn backed_off(db: Db<'_>) -> anyhow::Result<(bool, i64)> {
    let mut tx = db.begin().await?;
    let state: Option<(bool, i64)> = sqlx::query_as(
        "SELECT coalesce(retry_after > timezone('UTC', now()), false), scan_id \
         FROM shop.curation_attestation WHERE network = $1",
    )
    .bind(ChainNet::Matic.db_name())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(state.unwrap_or((false, 0)))
}

/// How long after an attempt left nothing to do (nothing owed, or a
/// finished scan with nothing waiting) the next one checks the debt again:
/// the candidates scan, 100 to 160 ms on mainnet's volume, up to the
/// finalized height then. Any debt, whatever stored it, shows up within
/// this, and the steady state, a residual of disputes included, costs one
/// debt check per this much time.
const DEBT_RECHECK: Duration = Duration::from_secs(60);

/// Whether an attempt left nothing to do less than [`DEBT_RECHECK`] ago
/// ([`nothing_to_do`]): then this one reads nothing else.
async fn idle(db: Db<'_>) -> anyhow::Result<bool> {
    let mut tx = db.begin().await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.curation_attestation \
                        WHERE network = $1 \
                          AND debt_checked_at > timezone('UTC', now()) - make_interval(secs => $2))",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(DEBT_RECHECK.as_secs_f64())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(recent)
}

/// [`idle`] for tests, within a five-second budget.
#[cfg(test)]
pub(super) async fn idle_now(pool: &PgPool) -> bool {
    let budget = Duration::from_secs(5);
    let now = Instant::now();
    let db = Db {
        pool,
        deadline: now + budget,
        calls_end: now + budget - budget / 5,
        call_cap: budget / 2,
    };
    idle(db).await.unwrap()
}

/// Records that the attempt that `seen` the repair left nothing to do, so
/// that [`idle`] skips the debt check for [`DEBT_RECHECK`]. Fenced as the
/// other scheduling writes ([`scheduling`]).
async fn nothing_to_do(db: Db<'_>, seen: Seen) -> anyhow::Result<()> {
    let Some(mut tx) = scheduling(db, seen).await? else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO shop.curation_attestation AS a (network, debt_checked_at) \
         VALUES ($1, timezone('UTC', now())) \
         ON CONFLICT (network) DO UPDATE SET debt_checked_at = EXCLUDED.debt_checked_at \
         WHERE a.scan_id = $2",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(seen.scan_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// After an attempt: a clean one clears the repair's backoff, a failure of
/// either source backs it off (30 seconds, doubling, at most an hour); a
/// budget that ran out changes nothing. Only while what the attempt `seen`
/// still stands ([`scheduling`]): a superseded attempt leaves its
/// successor's backoff alone. One that failed before it saw anything backs
/// off without counting a failure, fenced on the scan id it began on.
async fn settle(
    db: Db<'_>,
    result: anyhow::Result<()>,
    seen: Option<Seen>,
    scan_before: i64,
) -> anyhow::Result<()> {
    let net = ChainNet::Matic.db_name();
    let failed = match result {
        Ok(()) => false,
        Err(e) if out_of_budget(&e) => return Ok(()),
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "collections matic: the curation repair backs off; the walk goes on"
            );
            true
        }
    };
    let Some(seen) = seen else {
        // A failure before the attempt saw anything (its own first reads):
        // it backs off all the same, without counting toward a new pin, and
        // only the scan it began on (`scan_before`), never a successor's.
        // It read no walk token to check ([`scheduling`]), so a superseded
        // process can write this too: at most it holds that scan's repair
        // back 30 seconds, and never shortens a longer backoff.
        if failed {
            let mut tx = db.begin().await?;
            sqlx::query(
                "INSERT INTO shop.curation_attestation AS a (network, retry_after) \
                 VALUES ($1, timezone('UTC', now()) + interval '30 seconds') \
                 ON CONFLICT (network) DO UPDATE SET retry_after = greatest(a.retry_after, EXCLUDED.retry_after) \
                 WHERE a.scan_id = $2",
            )
            .bind(net)
            .bind(scan_before)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
        }
        return Ok(());
    };
    let Some(mut tx) = scheduling(db, seen).await? else {
        return Ok(());
    };
    if failed {
        sqlx::query(
            "INSERT INTO shop.curation_attestation AS a (network, failures, retry_after) \
             VALUES ($1, 1, timezone('UTC', now()) + interval '30 seconds') \
             ON CONFLICT (network) DO UPDATE SET failures = a.failures + 1, \
                 retry_after = timezone('UTC', now()) + least(interval '30 seconds' * power(2, least(a.failures, 10)), interval '1 hour') \
             WHERE a.scan_id = $2",
        )
        .bind(net)
        .bind(seen.scan_id)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE shop.curation_attestation SET failures = 0, retry_after = NULL \
             WHERE network = $1 AND scan_id = $2 AND (failures > 0 OR retry_after IS NOT NULL)",
        )
        .bind(net)
        .bind(seen.scan_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// What an attempt saw of the repair's own state: the scan id (0 before
/// any pin) and the walk (owner generation, epoch). Its scheduling writes
/// (the pin's search mark, a new pin, the backoff) apply only while both
/// still stand.
#[derive(Clone, Copy)]
struct Seen {
    scan_id: i64,
    walk: (i64, i64),
}

/// Opens a transaction in which an attempt that saw `seen` may still write
/// the repair's scheduling state: the repair's row locked, then the walk's
/// reads lock, shared, and its token the one seen, as [`fenced`] takes
/// them. `None`, with nothing held, once the walk moved. Each write also
/// requires the scan id seen (0 before any pin) on the row it changes, so
/// an attempt another one superseded leaves its successor's state alone.
async fn scheduling(db: Db<'_>, seen: Seen) -> anyhow::Result<Option<Tx>> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT 1 FROM shop.curation_attestation WHERE network = $1 FOR UPDATE")
        .bind(ChainNet::Matic.db_name())
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1, $2)")
        .bind(READS_LOCK)
        .bind(ChainNet::Matic.chain_id_i32())
        .execute(&mut *tx)
        .await?;
    if reads_token(&mut *tx, ChainNet::Matic).await? != Some(seen.walk) {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

/// What an attempt starts from, read on one snapshot, so the candidates are
/// the walk's as it reads: the candidates with no row at or below the
/// finalized block, the walk (owner generation, epoch), the scan, the
/// repair's scan id (0 before any pin), whether a finished scan may start
/// again, the failed attempts in a row, and the round in use.
struct Start {
    owed: Vec<Candidate>,
    walk: (i64, i64),
    scan: Option<Scan>,
    scan_id: i64,
    rescan_due: bool,
    failures: i32,
    chunk: i64,
    /// Whether the scan, finished with its negatives checked, leaves an owed
    /// candidate unaccounted for ([`UNACCOUNTED`]).
    unaccounted: bool,
}

/// The Polygon chain the collections walk reads, as its cursor records it:
/// what dates the repair's pre-upgrade window
/// ([`curations::rescue_start`]). Mainnet's while no cursor is bound.
async fn walked_chain(conn: &mut PgConnection) -> sqlx::Result<i64> {
    Ok(sqlx::query_scalar::<_, Option<i64>>(
        "SELECT chain_id FROM shop.chain_cursor WHERE indexer = 'collections' AND network = 'matic'",
    )
    .fetch_optional(conn)
    .await?
    .flatten()
    .unwrap_or_else(|| ChainNet::Matic.chain_id()))
}

async fn start(db: Db<'_>, finalized: i64) -> anyhow::Result<Option<Start>> {
    let mut tx = db.snapshot().await?;
    let chain = walked_chain(&mut tx).await?;
    let owed = curations::rowless_candidates(&mut tx, chain, finalized, i64::MAX).await?;
    let walk = reads_token(&mut *tx, ChainNet::Matic).await?;
    let Some(walk) = walk else {
        tx.commit().await?;
        return Ok(None);
    };
    let scan = load_scan(&mut tx).await?;
    let (rescan_due, failures, chunk, scan_id): (bool, i32, i64, i64) = sqlx::query_as(
        "SELECT coalesce(bool_and(coalesce(negatives_at, finished_at) < timezone('UTC', now()) - make_interval(secs => $2)), true), \
                coalesce(max(failures), 0), coalesce(max(confirm_chunk), $3)::bigint, \
                coalesce(max(scan_id), 0) \
         FROM shop.curation_attestation WHERE network = $1",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(RESCAN_AFTER.as_secs_f64())
    .bind(CONFIRM_CHUNK)
    .fetch_one(&mut *tx)
    .await?;
    let unaccounted = match &scan {
        Some(scan) if scan.finished && scan.negatives_done => {
            unaccounted(&mut tx, &owed, scan.id).await?
        }
        _ => false,
    };
    tx.commit().await?;
    Ok(Some(Start {
        owed,
        walk,
        scan,
        scan_id,
        rescan_due,
        failures,
        chunk,
        unaccounted,
    }))
}

#[allow(
    clippy::too_many_arguments,
    reason = "one attempt's inputs, its tally and what it saw"
)]
async fn run(
    db: Db<'_>,
    rpc: &Rpc<'_>,
    graph: Budgeted<'_>,
    finalized: i64,
    page: i64,
    max_pages: usize,
    done: &mut Attested,
    seen: &mut Option<Seen>,
) -> anyhow::Result<()> {
    if idle(db).await? {
        return Ok(());
    }
    let Some(start) = start(db, finalized).await? else {
        return Ok(());
    };
    let mut saw = Seen {
        scan_id: start.scan_id,
        walk: start.walk,
    };
    *seen = Some(saw);
    if start.owed.is_empty() {
        return nothing_to_do(db, saw).await;
    }
    // The scan goes on while the walk it was pinned on stands; a finished
    // one starts again once due, or once debt it did not cover shows up (a
    // curation of an event stored since may be in the subgraph, unread or
    // read before the event was owed), an unfinished one after failing
    // [`REPIN_AFTER_FAILURES`] attempts in a row. `unaccounted` is only ever
    // true of a finished scan with its negatives checked.
    let mut scan = match start.scan {
        Some(scan)
            if scan.walk == start.walk
                && !(scan.finished && start.rescan_due)
                && !start.unaccounted
                && (scan.finished || start.failures < REPIN_AFTER_FAILURES) =>
        {
            scan
        }
        old => {
            if start.unaccounted {
                // Each costs a whole scan: visible, should it ever be
                // frequent.
                tracing::info!(
                    scan = old.map_or(0, |s| s.id),
                    owed = start.owed.len(),
                    "collections matic: debt the finished curation scan did not cover; a new scan is pinned for it"
                );
            }
            match pin(db, graph, finalized, &start.owed, saw).await? {
                Some(scan) => {
                    saw.scan_id = scan.id;
                    *seen = Some(saw);
                    scan
                }
                None => return Ok(()),
            }
        }
    };
    // A scan pinned above the finalized height this attempt was given (read
    // behind the one it was pinned at) waits: the candidates between would be
    // missing from what its pages are matched against.
    if scan.block_number > finalized {
        return Ok(());
    }
    let mut chunk = start.chunk;
    // A finished scan with nothing waiting: this attempt's debt check found
    // nothing to do, and the next comes a minute later.
    if nothing_waits(db, &scan).await? {
        return nothing_to_do(db, saw).await;
    }
    // Only what the scan covers: owed, as it is, since its pin, so every page
    // was matched against it. Anything else waits for the next scan.
    let Some(owed) = covered(db, &scan, start.owed).await? else {
        return Ok(());
    };
    if !read_pages(db, graph, page, max_pages, &owed, &mut scan, done).await? {
        return Ok(());
    }
    if !confirm_staged(db, rpc, page, &owed, &scan, &mut chunk, done).await? {
        return Ok(());
    }
    if !scan.negatives_done {
        settle_negatives(db, rpc, graph, &scan, &owed, &mut chunk, done).await?;
    }
    Ok(())
}

/// Whether `scan`, the one this attempt goes on with, has nothing left to
/// do: it is finished with its negatives checked, and no staged curation
/// waits (one with no row, not disputed by it, not deferred). Such a scan
/// was kept only with every owed candidate accounted for ([`UNACCOUNTED`]),
/// on the attempt's snapshot; one pinned meanwhile by another attempt gets
/// no stamp from this one ([`nothing_to_do`]).
async fn nothing_waits(db: Db<'_>, scan: &Scan) -> anyhow::Result<bool> {
    Ok(scan.finished && scan.negatives_done && staged_due(db, scan, 1, &[]).await?.is_empty())
}

async fn load_scan(conn: &mut PgConnection) -> anyhow::Result<Option<Scan>> {
    let row = sqlx::query(
        "SELECT scan_id, walk_owner, walk_epoch, deployment, block_number, block_hash, last_id, \
                finished_at IS NOT NULL AS finished, negatives_at IS NOT NULL AS negatives_done \
         FROM shop.curation_attestation WHERE network = $1 AND deployment IS NOT NULL",
    )
    .bind(ChainNet::Matic.db_name())
    .fetch_optional(&mut *conn)
    .await?;
    row.map(|r| {
        Ok(Scan {
            id: r.try_get("scan_id")?,
            walk: (r.try_get("walk_owner")?, r.try_get("walk_epoch")?),
            deployment: r.try_get("deployment")?,
            block_number: r.try_get("block_number")?,
            block_hash: r.try_get("block_hash")?,
            last_id: r.try_get("last_id")?,
            finished: r.try_get("finished")?,
            negatives_done: r.try_get("negatives_done")?,
        })
    })
    .transpose()
}

/// Opens a write of `scan`: locks the scan's row, then takes the walk's
/// reads lock, shared (a rewind, a rebuild or a new owner holds it
/// exclusive), and checks that neither moved since the scan was pinned: the
/// same scan id, the walk's same owner generation and epoch. `None`, with
/// nothing held, when either moved.
async fn fenced(db: Db<'_>, scan: &Scan) -> anyhow::Result<Option<Tx>> {
    let mut tx = db.begin().await?;
    let id: Option<i64> = sqlx::query_scalar(
        "SELECT scan_id FROM shop.curation_attestation \
         WHERE network = $1 AND deployment IS NOT NULL FOR UPDATE",
    )
    .bind(ChainNet::Matic.db_name())
    .fetch_optional(&mut *tx)
    .await?;
    if id != Some(scan.id) {
        tx.rollback().await?;
        return Ok(None);
    }
    sqlx::query("SELECT pg_advisory_xact_lock_shared($1, $2)")
        .bind(READS_LOCK)
        .bind(ChainNet::Matic.chain_id_i32())
        .execute(&mut *tx)
        .await?;
    if reads_token(&mut *tx, ChainNet::Matic).await? != Some(scan.walk) {
        tx.rollback().await?;
        return Ok(None);
    }
    Ok(Some(tx))
}

/// Pins a new scan at a checkpoint of the collections walk that the
/// subgraph serves: at or below `finalized`, at or above every owed event,
/// the newest first, read with the walk's owner generation and epoch in one
/// statement, and pinned only on the walk the candidates `owed` were read on
/// (`walk`). The first the subgraph's `_meta` at its hash confirms (same
/// number and hash, no indexing errors, the deployment it answers from,
/// which every page must then share) is written ([`write_pin`]): in the
/// common case, one subgraph read.
///
/// The search resumes across attempts: each refused checkpoint lowers
/// `pin_below` on the scan's row, so the next try starts under it, and after
/// the first refusal the subgraph's own indexed block lowers it past every
/// checkpoint the subgraph has not reached. [`PIN_CANDIDATES`] subgraph
/// reads per attempt at most; with no covering checkpoint left under the
/// mark, it starts again from the newest. `None` when the walk or the
/// repair's scan moved since the attempt `seen` them: a superseded attempt
/// neither reads for nor writes its successor's search.
async fn pin(
    db: Db<'_>,
    graph: Budgeted<'_>,
    finalized: i64,
    owed: &[Candidate],
    seen: Seen,
) -> anyhow::Result<Option<Scan>> {
    let net = ChainNet::Matic.db_name();
    let highest = owed.iter().map(|c| c.block_number).max().unwrap_or(0);
    let mut reads = 0;
    let mut head_read = false;
    loop {
        let mut tx = db.begin().await?;
        let found: Option<(i64, i64, Option<i64>, Option<String>)> = sqlx::query_as(
            "SELECT c.owner_generation, coalesce(w.epoch, 0), k.block_number, k.block_hash \
             FROM shop.chain_cursor c \
             LEFT JOIN shop.collection_walk w ON w.network = c.network \
             LEFT JOIN shop.curation_attestation a ON a.network = c.network \
             LEFT JOIN LATERAL (SELECT p.block_number, p.block_hash FROM shop.chain_checkpoint p \
                                WHERE p.indexer = c.indexer AND p.network = c.network \
                                  AND p.block_number <= $2 AND p.block_number >= $3 \
                                  AND (a.pin_below IS NULL OR p.block_number < a.pin_below) \
                                ORDER BY p.block_number DESC LIMIT 1) k ON true \
             WHERE c.indexer = 'collections' AND c.network = $1",
        )
        .bind(net)
        .bind(finalized)
        .bind(highest)
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        let Some((owner, epoch, number, hash)) = found else {
            anyhow::bail!("the collections walk has no cursor");
        };
        if (owner, epoch) != seen.walk {
            return Ok(None);
        }
        let (Some(block_number), Some(block_hash)) = (number, hash) else {
            if !set_pin_below(db, seen, None).await? {
                return Ok(None);
            }
            anyhow::bail!(
                "the subgraph serves no checkpoint of the collections walk covering the owed history; the search starts again from the newest"
            );
        };
        if reads >= PIN_CANDIDATES {
            anyhow::bail!(
                "the subgraph refused {reads} reads of the collections walk's checkpoints; the search goes on at {block_number} and below"
            );
        }
        reads += 1;
        // Only an answer moves the search on: a refusal, or a block other than
        // the checkpoint. A subgraph that fails to answer fails the attempt.
        let refused = match graph.call(META_AT_HASH, json!({ "h": block_hash })).await {
            Err(e) if e.is::<GraphRefused>() => format!("{e:#}"),
            Err(e) => return Err(e),
            Ok(data) => {
                let meta = &data["_meta"];
                anyhow::ensure!(
                    meta["hasIndexingErrors"] == Value::Bool(false),
                    "the subgraph reports indexing errors"
                );
                let deployment = meta["deployment"]
                    .as_str()
                    .filter(|d| is_deployment(d))
                    .ok_or_else(|| anyhow::anyhow!("the subgraph names no deployment id"))?;
                let scan = Scan {
                    id: 0,
                    walk: seen.walk,
                    deployment: deployment.to_string(),
                    block_number,
                    block_hash: block_hash.to_ascii_lowercase(),
                    last_id: String::new(),
                    finished: false,
                    negatives_done: false,
                };
                match check_meta(meta, &scan) {
                    Ok(()) => return write_pin(db, scan, seen, owed).await,
                    Err(e) => format!("{e:#}"),
                }
            }
        };
        tracing::info!(
            block = block_number,
            why = %refused,
            "collections matic: the subgraph does not serve this checkpoint; the pin tries an older one"
        );
        if !set_pin_below(db, seen, Some(block_number)).await? {
            return Ok(None);
        }
        if !head_read && reads < PIN_CANDIDATES {
            head_read = true;
            reads += 1;
            match graph
                .call("{ _meta { block { number } } }", json!({}))
                .await
            {
                Ok(head) => {
                    if let Some(indexed) = head["_meta"]["block"]["number"].as_i64()
                        && indexed < block_number
                        && !set_pin_below(db, seen, Some(indexed.saturating_add(1))).await?
                    {
                        return Ok(None);
                    }
                }
                Err(e) if e.is::<GraphRefused>() => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// Keeps where the pin's search goes on (`None`: from the newest), while
/// what the attempt `seen` stands ([`scheduling`]); `false`, with nothing
/// written, once it moved.
async fn set_pin_below(db: Db<'_>, seen: Seen, below: Option<i64>) -> anyhow::Result<bool> {
    let Some(mut tx) = scheduling(db, seen).await? else {
        return Ok(false);
    };
    let set = sqlx::query(
        "INSERT INTO shop.curation_attestation AS a (network, pin_below) VALUES ($1, $2) \
         ON CONFLICT (network) DO UPDATE SET pin_below = EXCLUDED.pin_below \
         WHERE a.scan_id = $3",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(below)
    .bind(seen.scan_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(set == 1)
}

/// Writes the pin `scan`, in one transaction fenced by what the attempt
/// `seen` ([`scheduling`]), under a new scan id, with the old scan's
/// staging, deferrals, absent runs, proven heights, log evidence and
/// coverage dropped, the search mark cleared and no failures counted: the
/// failures that led
/// to a new pin were the old one's, so a new pin is not pinned again while
/// an attempt cut by its budget reads its first pages. The new scan covers
/// the candidates `owed`, as they are ([`checked_identity`]), every one at
/// or below its block ([`pin`] takes none under the highest); every page it
/// reads comes after. `None`, with nothing written, when the walk or the
/// repair's scan moved since.
async fn write_pin(
    db: Db<'_>,
    mut scan: Scan,
    seen: Seen,
    owed: &[Candidate],
) -> anyhow::Result<Option<Scan>> {
    let net = ChainNet::Matic.db_name();
    let (owner, epoch) = scan.walk;
    let Some(mut tx) = scheduling(db, seen).await? else {
        return Ok(None);
    };
    let id: Option<i64> = sqlx::query_scalar(
        "INSERT INTO shop.curation_attestation AS a \
             (network, scan_id, walk_owner, walk_epoch, deployment, block_number, block_hash, last_id) \
         VALUES ($1, 1, $2, $3, $4, $5, $6, '') \
         ON CONFLICT (network) DO UPDATE SET scan_id = a.scan_id + 1, \
             walk_owner = EXCLUDED.walk_owner, walk_epoch = EXCLUDED.walk_epoch, \
             deployment = EXCLUDED.deployment, block_number = EXCLUDED.block_number, \
             block_hash = EXCLUDED.block_hash, last_id = '', finished_at = NULL, negatives_at = NULL, \
             pin_below = NULL, failures = 0 \
         WHERE a.scan_id = $7 \
         RETURNING scan_id",
    )
    .bind(net)
    .bind(owner)
    .bind(epoch)
    .bind(&scan.deployment)
    .bind(scan.block_number)
    .bind(&scan.block_hash)
    .bind(seen.scan_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(id) = id else {
        tx.rollback().await?;
        return Ok(None);
    };
    scan.id = id;
    // What an earlier scan staged, deferred or proved belongs to its own pin.
    sqlx::query("DELETE FROM shop.curation_attestation_staged WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.curation_attestation_retry WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.curation_attestation_height WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.curation_attestation_log WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.curation_attestation_absent WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM shop.curation_attestation_covered WHERE network = $1")
        .bind(net)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO shop.curation_attestation_covered (network, scan_id, block_number, log_index, event_digest) \
         SELECT $1, $2, o.b, o.l, o.d FROM UNNEST($3::bigint[], $4::int[], $5::text[]) AS o(b, l, d) \
         WHERE EXISTS (SELECT 1 FROM shop.collection_event e \
                       WHERE e.network = $1 AND e.block_number = o.b AND e.log_index = o.l)",
    )
    .bind(net)
    .bind(id)
    .bind(owed.iter().map(|c| c.block_number).collect::<Vec<_>>())
    .bind(owed.iter().map(|c| c.log_index).collect::<Vec<_>>())
    .bind(owed.iter().map(checked_identity).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(scan))
}

/// The candidates of `owed` (the attempt's, read on its snapshot) that
/// `scan` covers: owed, as they are, since it was pinned ([`write_pin`]),
/// by every attempt of the scan, so that every page it read was matched
/// against each of them. Only these are the scan's to stage, confirm or
/// check as negatives. First, the coverage of every candidate this attempt
/// does not owe as it was pinned (resolved, out of the candidates rule for
/// now, changed, or gone) is dropped, before the attempt reads any page: it
/// would be matched against none of them, so the scan never judges it
/// again, even once it is owed as it was. Any candidate not covered (stored
/// or changed since the pin, or dropped) may have its curation on a page
/// read without it: it waits, unaccounted for ([`UNACCOUNTED`]), for the
/// next scan, pinned once this one is done. In one transaction fenced by
/// the scan and the walk ([`fenced`]); `None` when either moved.
async fn covered(
    db: Db<'_>,
    scan: &Scan,
    owed: Vec<Candidate>,
) -> anyhow::Result<Option<Vec<Candidate>>> {
    let net = ChainNet::Matic.db_name();
    let positions = owed.iter().map(|c| c.block_number).collect::<Vec<_>>();
    let indexes = owed.iter().map(|c| c.log_index).collect::<Vec<_>>();
    let digests = owed.iter().map(checked_identity).collect::<Vec<_>>();
    let Some(mut tx) = fenced(db, scan).await? else {
        return Ok(None);
    };
    sqlx::query(
        "DELETE FROM shop.curation_attestation_covered v \
         WHERE v.network = $1 AND v.scan_id = $2 \
           AND NOT EXISTS (SELECT 1 FROM UNNEST($3::bigint[], $4::int[], $5::text[]) AS o(b, l, d) \
                           WHERE o.b = v.block_number AND o.l = v.log_index AND o.d = v.event_digest)",
    )
    .bind(net)
    .bind(scan.id)
    .bind(&positions)
    .bind(&indexes)
    .bind(&digests)
    .execute(&mut *tx)
    .await?;
    // What is left is owed by this attempt as it was pinned, each at its
    // position.
    let covered: BTreeSet<(i64, i32)> = sqlx::query_as::<_, (i64, i32)>(
        "SELECT block_number, log_index FROM shop.curation_attestation_covered \
         WHERE network = $1 AND scan_id = $2",
    )
    .bind(net)
    .bind(scan.id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    tx.commit().await?;
    Ok(Some(
        owed.into_iter()
            .filter(|c| covered.contains(&(c.block_number, c.log_index)))
            .collect(),
    ))
}

/// The subgraph's `_meta` answer must be the pinned block of the pinned
/// deployment, without indexing errors.
fn check_meta(meta: &Value, scan: &Scan) -> anyhow::Result<()> {
    let number = meta["block"]["number"].as_i64();
    let hash = meta["block"]["hash"].as_str().map(str::to_ascii_lowercase);
    anyhow::ensure!(
        meta["hasIndexingErrors"] == Value::Bool(false),
        "the subgraph reports indexing errors"
    );
    anyhow::ensure!(
        meta["deployment"].as_str() == Some(scan.deployment.as_str()),
        "the subgraph answered from deployment {}, not the pinned {}",
        clip(&meta["deployment"].to_string()),
        clip(&scan.deployment)
    );
    anyhow::ensure!(
        number == Some(scan.block_number) && hash.as_deref() == Some(scan.block_hash.as_str()),
        "the subgraph answered at block {number:?} {}, not the pinned {} {}",
        clip(hash.as_deref().unwrap_or("none")),
        scan.block_number,
        scan.block_hash
    );
    Ok(())
}

/// The block hash the subgraph's `_meta` at height `block` names, if that
/// answer is of the pinned deployment, without indexing errors, at that
/// height (at or below the pin), and a well-formed hash; otherwise why not.
fn meta_hash(meta: &Value, block: i64, scan: &Scan) -> Result<String, String> {
    if meta["deployment"].as_str() != Some(scan.deployment.as_str()) {
        return Err(format!(
            "deployment {}, not the pinned {}",
            clip(&meta["deployment"].to_string()),
            clip(&scan.deployment)
        ));
    }
    if meta["hasIndexingErrors"] != Value::Bool(false) {
        return Err(format!(
            "hasIndexingErrors {}",
            clip(&meta["hasIndexingErrors"].to_string())
        ));
    }
    if block > scan.block_number || meta["block"]["number"].as_i64() != Some(block) {
        return Err(format!(
            "block {} for height {block} (pinned at {})",
            clip(&meta["block"]["number"].to_string()),
            scan.block_number
        ));
    }
    meta["block"]["hash"]
        .as_str()
        .map(str::to_ascii_lowercase)
        .filter(|h| is_tx_hash(h))
        .ok_or_else(|| format!("block hash {}", clip(&meta["block"]["hash"].to_string())))
}

/// The subgraph within an attempt's budget: each call waits `cap` at most,
/// and none starts past `deadline`.
#[derive(Clone, Copy)]
struct Budgeted<'a> {
    graph: Graph<'a>,
    deadline: Instant,
    cap: Duration,
}

impl Budgeted<'_> {
    /// One call. Cut short by the deadline it is [`OutOfBudget`]; past its
    /// own `cap` the subgraph stalled, a failure the repair backs off for;
    /// answered with GraphQL errors it is [`GraphRefused`].
    async fn call(&self, query: &str, variables: Value) -> anyhow::Result<Value> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(OutOfBudget.into());
        }
        let wait = left.min(self.cap);
        match tokio::time::timeout(
            wait,
            crate::chain_index::graph::graph_query_classified(
                self.graph.index,
                self.graph.url,
                query,
                variables,
            ),
        )
        .await
        {
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(crate::chain_index::graph::GraphQueryError::Refused(e))) => {
                Err(GraphRefused(clip(&e)).into())
            }
            Ok(Err(e)) => Err(anyhow::anyhow!("subgraph: {}", clip(&e.to_string()))),
            Err(_) if wait < self.cap => Err(OutOfBudget.into()),
            Err(_) => Err(anyhow::anyhow!(
                "the subgraph did not answer within {:?}",
                self.cap
            )),
        }
    }
}

/// A subgraph curation, its id taken apart.
#[derive(Clone, Debug)]
struct Attestation {
    id: String,
    collection: String,
    tx_hash: String,
    log_index: i32,
    timestamp: i64,
    is_approved: bool,
    curator: String,
}

/// The event a curation id (`collection-txHash-logIndex`) names: its
/// collection and log index, read from the id alone.
fn identity_of(id: &str) -> Option<(String, i32)> {
    let id = id.to_ascii_lowercase();
    let parts: Vec<&str> = id.split('-').collect();
    let [collection, _, log_index] = parts.as_slice() else {
        return None;
    };
    let address = collection.strip_prefix("0x")?;
    if address.len() != 40
        || !address.bytes().all(|b| b.is_ascii_hexdigit())
        || log_index.is_empty()
        || !log_index.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some((collection.to_string(), log_index.parse().ok()?))
}

/// The curation `c`, if its id (`collection-txHash-logIndex`) agrees with its
/// own collection and hash fields.
fn attestation_of(c: &Value) -> Result<Attestation, &'static str> {
    let id = c["id"].as_str().ok_or("no id")?.to_ascii_lowercase();
    let parts: Vec<&str> = id.split('-').collect();
    let [collection, tx_hash, log_index] = parts.as_slice() else {
        return Err("an id not collection-hash-index");
    };
    let named = c["collection"]["id"]
        .as_str()
        .ok_or("no collection")?
        .to_ascii_lowercase();
    let hash = c["txHash"]
        .as_str()
        .ok_or("no txHash")?
        .to_ascii_lowercase();
    if *collection != named || *tx_hash != hash || !is_tx_hash(&hash) {
        return Err("an id that disagrees with its fields");
    }
    if !is_address(&named) {
        return Err("a collection not an address");
    }
    if !log_index.bytes().all(|b| b.is_ascii_digit()) {
        return Err("a log index not decimal");
    }
    Ok(Attestation {
        collection: named,
        tx_hash: hash,
        log_index: log_index.parse().map_err(|_| "a log index out of range")?,
        timestamp: c["timestamp"]
            .as_str()
            .and_then(|t| t.parse().ok())
            .ok_or("no timestamp")?,
        is_approved: c["isApproved"].as_bool().ok_or("no isApproved")?,
        curator: c["curator"]["id"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .filter(|curator| is_address(curator))
            .ok_or("no curator address")?,
        id,
    })
}

/// Whether `s` can be a subgraph deployment id (an IPFS CID such as
/// `Qm…`): 1 to 100 ASCII letters and digits. The pin keeps only such a
/// one, so what every later check and line quotes is bounded.
fn is_deployment(s: &str) -> bool {
    (1..=100).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Whether `s` is a lowercase address (`0x` and 40 hex digits).
fn is_address(s: &str) -> bool {
    s.strip_prefix("0x").is_some_and(|hex| {
        hex.len() == 40
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Untrusted text from the subgraph, bounded for a reason or a log line:
/// its first 200 characters, and its length beyond.
fn clip(text: &str) -> String {
    match text.char_indices().nth(200) {
        Some((at, _)) => format!("{}… ({} bytes)", &text[..at], text.len()),
        None => text.to_string(),
    }
}

fn index_candidates(owed: &[Candidate]) -> HashMap<(String, i32, i64), Vec<&Candidate>> {
    let mut by: HashMap<(String, i32, i64), Vec<&Candidate>> = HashMap::new();
    for c in owed {
        by.entry((c.collection.clone(), c.log_index, c.block_time))
            .or_default()
            .push(c);
    }
    by
}

/// A `SetApproved` attests its own value; a `RescueItem` curation is an
/// approval.
fn approval_agrees(c: &Candidate, is_approved: bool) -> bool {
    match c.kind.as_str() {
        "set_approved" => c.flag == Some(is_approved),
        _ => is_approved,
    }
}

/// The scan, first: the pages of the pinned view from the scan's position,
/// each staged with the scan's progress ([`stage`]), with no RPC and no row
/// written, so no attestation is visible before uniqueness across the whole
/// view is known. A page is read whole or not at all: a list of curations
/// in increasing id order past the position, each matched to the candidates
/// or, unreadable, disputing the event its id names. `false` when the
/// attempt ends before the view is read whole.
async fn read_pages(
    db: Db<'_>,
    graph: Budgeted<'_>,
    page: i64,
    max_pages: usize,
    owed: &[Candidate],
    scan: &mut Scan,
    done: &mut Attested,
) -> anyhow::Result<bool> {
    let by_key = index_candidates(owed);
    while !scan.finished {
        if Instant::now() >= db.deadline || done.pages >= max_pages {
            return Ok(false);
        }
        let data = graph
            .call(
                PAGE_QUERY,
                json!({ "h": scan.block_hash, "last": scan.last_id, "n": page }),
            )
            .await?;
        check_meta(&data["_meta"], scan)?;
        let rows = data["curations"].as_array().ok_or_else(|| {
            anyhow::anyhow!(
                "the subgraph's page has no curations list: {}",
                clip(&data["curations"].to_string())
            )
        })?;
        let mut last = scan.last_id.clone();
        for c in rows {
            let id = c["id"].as_str().ok_or_else(|| {
                anyhow::anyhow!("a curation without an id: {}", clip(&c.to_string()))
            })?;
            anyhow::ensure!(
                id > last.as_str(),
                "the subgraph's page is out of id order: {} after {}",
                clip(id),
                clip(&last)
            );
            last = id.to_string();
        }
        let mut staged: Vec<(&Candidate, Attestation)> = Vec::new();
        let mut verdicts: Vec<(&Candidate, Verdict)> = Vec::new();
        for c in rows {
            match attestation_of(c) {
                Ok(a) => match by_key
                    .get(&(a.collection.clone(), a.log_index, a.timestamp))
                    .map(Vec::as_slice)
                {
                    None | Some([]) => {}
                    Some([candidate]) if approval_agrees(candidate, a.is_approved) => {
                        staged.push((*candidate, a));
                    }
                    Some([candidate]) => verdicts.push((
                        *candidate,
                        Verdict::Disagreed(format!(
                            "contradicts: the event is {} with flag {:?}; the subgraph's curation {} has isApproved {}",
                            candidate.kind, candidate.flag, a.id, a.is_approved
                        )),
                    )),
                    Some(many) => {
                        let at = many
                            .iter()
                            .map(|m| format!("({}, {})", m.block_number, m.log_index))
                            .collect::<Vec<_>>()
                            .join(", ");
                        for candidate in many {
                            verdicts.push((
                                *candidate,
                                Verdict::Disagreed(format!(
                                    "ambiguous: the subgraph's curation {} matches {} events: {at}",
                                    a.id,
                                    many.len()
                                )),
                            ));
                        }
                    }
                },
                Err(why) => {
                    let id = c["id"].as_str().unwrap_or_default();
                    let (collection, log_index) = identity_of(id).ok_or_else(|| {
                        anyhow::anyhow!("the subgraph's curation {} names no event: {why}", clip(id))
                    })?;
                    let time = c["timestamp"].as_str().and_then(|t| t.parse::<i64>().ok());
                    for candidate in owed.iter().filter(|o| {
                        o.collection == collection
                            && o.log_index == log_index
                            && time.is_none_or(|t| t == o.block_time)
                    }) {
                        verdicts.push((
                            candidate,
                            Verdict::Disagreed(format!(
                                "malformed: the subgraph's curation {} names this event but cannot be read ({why})",
                                clip(id)
                            )),
                        ));
                    }
                }
            }
        }
        let progress = Scan {
            last_id: last,
            finished: i64::try_from(rows.len())? < page,
            ..scan.clone()
        };
        let Some(disputed) = stage(db, &progress, &staged, &verdicts).await? else {
            return Ok(false);
        };
        *scan = progress;
        done.pages += 1;
        done.disagreed += disputed;
    }
    Ok(true)
}

/// Then, once the whole view is staged, each event exactly one curation
/// attests is confirmed through the RPC; one more attest is a disagreement.
/// An attestation is used only for the event it matched: the same block
/// time and approval. Events are taken the least tried first, `chunk` a
/// round ([`next_chunk`]; `page` at most), each once an attempt, and each
/// round is saved as it completes; one whose evidence is missing is
/// deferred on its own backoff, so it holds back no other. `false` when the
/// attempt ended first.
async fn confirm_staged(
    db: Db<'_>,
    rpc: &Rpc<'_>,
    page: i64,
    owed: &[Candidate],
    scan: &Scan,
    chunk: &mut i64,
    done: &mut Attested,
) -> anyhow::Result<bool> {
    let by_position: HashMap<(i64, i32), &Candidate> = owed
        .iter()
        .map(|c| ((c.block_number, c.log_index), c))
        .collect();
    let mut tried: Vec<(i64, i32)> = Vec::new();
    let mut kept = kept_evidence(db).await?;
    loop {
        if Instant::now() >= db.calls_end {
            return Ok(false);
        }
        let pending = staged_due(db, scan, page.min(*chunk).max(1), &tried).await?;
        if pending.is_empty() {
            return Ok(true);
        }
        let mut unique: Vec<(&Candidate, Attestation)> = Vec::new();
        let mut verdicts: Vec<(&Candidate, Verdict)> = Vec::new();
        for (position, seen) in &pending {
            tried.push(*position);
            let Some(candidate) = by_position.get(position) else {
                continue;
            };
            match seen.as_slice() {
                [one]
                    if one.timestamp != candidate.block_time
                        || !approval_agrees(candidate, one.is_approved) =>
                {
                    tracing::warn!(
                        block = candidate.block_number,
                        log_index = candidate.log_index,
                        curation = %one.id,
                        "collections matic: a staged curation no longer matches its event; it stays unknown until a scan attests it"
                    );
                }
                [one] => unique.push((
                    *candidate,
                    Attestation {
                        id: one.id.clone(),
                        collection: candidate.collection.clone(),
                        tx_hash: one.tx_hash.clone(),
                        log_index: candidate.log_index,
                        timestamp: one.timestamp,
                        is_approved: one.is_approved,
                        curator: one.curator.clone(),
                    },
                )),
                many => verdicts.push((
                    *candidate,
                    Verdict::Disagreed(format!(
                        "ambiguous: {} curations of the subgraph attest this event: {}",
                        many.len(),
                        many.iter()
                            .map(|a| format!(
                                "{} (transaction {}, curator {})",
                                a.id, a.tx_hash, a.curator
                            ))
                            .collect::<Vec<_>>()
                            .join("; ")
                    )),
                )),
            }
        }
        let (read, evidence) = confirm_attested(
            rpc,
            &unique,
            &kept,
            width(*chunk),
            db.calls_end,
            db.call_cap,
        )
        .await;
        verdicts.extend(read);
        let next = next_chunk(*chunk, pending.len(), &verdicts);
        let Some(saved) = save(db, scan, &verdicts, next, &evidence).await? else {
            return Ok(false);
        };
        remember(&mut kept, &verdicts, evidence);
        *chunk = next;
        done.confirmed += saved.written;
        done.disagreed += saved.disputed;
    }
}

/// The requests a send of a round of size `chunk` carries at most.
fn width(chunk: i64) -> usize {
    usize::try_from(chunk).unwrap_or(1).max(1)
}

/// The round after one of `round` events read with `verdicts`: half of it
/// when its network calls ran out of time with nothing in it settled
/// (confirmed, disputed or deferred), twice `chunk` (to [`CONFIRM_CHUNK`])
/// after a whole round read in time, else `chunk` again. A slow endpoint so
/// shrinks the round until what it reads in an attempt is saved.
fn next_chunk(chunk: i64, round: usize, verdicts: &[(&Candidate, Verdict)]) -> i64 {
    let round = i64::try_from(round).unwrap_or(i64::MAX);
    let cut = verdicts.iter().any(|(_, v)| matches!(v, Verdict::Untried));
    let settled = verdicts.iter().any(|(_, v)| !matches!(v, Verdict::Untried));
    if cut && !settled {
        (round / 2).max(1)
    } else if !cut && round >= chunk {
        chunk.saturating_mul(2).min(CONFIRM_CHUNK)
    } else {
        chunk
    }
}

/// Last, the candidates the scan found no curation for ([`negatives`]), but
/// those staged, disputed by this scan, or deferred and not yet due. The
/// scan's negatives are done once every one is settled.
#[allow(
    clippy::too_many_arguments,
    reason = "one attempt's inputs and its tally"
)]
async fn settle_negatives(
    db: Db<'_>,
    rpc: &Rpc<'_>,
    graph: Budgeted<'_>,
    scan: &Scan,
    owed: &[Candidate],
    chunk: &mut i64,
    done: &mut Attested,
) -> anyhow::Result<()> {
    let net = ChainNet::Matic.db_name();
    let mut tx = db.begin().await?;
    // What the scan left of the attempt's candidates (`owed`, the scan's
    // own): those still with no row, since the attempt may have written
    // some. A row is written only if its stored event is still the
    // candidate confirmed ([`save`]).
    let written: BTreeSet<(i64, i32)> = sqlx::query_as::<_, (i64, i32)>(
        "SELECT x.block_number, x.log_index FROM shop.collection_event_tx x \
         JOIN UNNEST($2::bigint[], $3::int[]) AS o(b, l) ON o.b = x.block_number AND o.l = x.log_index \
         WHERE x.network = $1",
    )
    .bind(net)
    .bind(owed.iter().map(|c| c.block_number).collect::<Vec<_>>())
    .bind(owed.iter().map(|c| c.log_index).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let still: Vec<&Candidate> = owed
        .iter()
        .filter(|c| !written.contains(&(c.block_number, c.log_index)))
        .collect();
    let set_aside: Vec<(i64, i32, bool)> = sqlx::query_as(
        "SELECT block_number, log_index, false FROM shop.curation_attestation_staged WHERE network = $1 \
         UNION SELECT block_number, log_index, false FROM shop.curation_disagreement \
               WHERE network = $1 AND scan_id = $2 \
         UNION SELECT block_number, log_index, true FROM shop.curation_attestation_retry \
               WHERE network = $1 AND retry_after > timezone('UTC', now())",
    )
    .bind(net)
    .bind(scan.id)
    .fetch_all(&mut *tx)
    .await?;
    let proven: HashMap<i64, String> = sqlx::query_as::<_, (i64, String)>(
        "SELECT block_number, block_hash FROM shop.curation_attestation_height WHERE network = $1",
    )
    .bind(net)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    tx.commit().await?;
    let attested: BTreeSet<(i64, i32)> = set_aside
        .iter()
        .filter(|(.., deferred)| !deferred)
        .map(|(b, l, _)| (*b, *l))
        .collect();
    let deferred: BTreeSet<(i64, i32)> = set_aside
        .iter()
        .filter(|(.., deferred)| *deferred)
        .map(|(b, l, _)| (*b, *l))
        .collect();
    let mut waiting = false;
    let left: Vec<&Candidate> = still
        .into_iter()
        .filter(|c| {
            let at = (c.block_number, c.log_index);
            if attested.contains(&at) {
                return false;
            }
            waiting |= deferred.contains(&at);
            !deferred.contains(&at)
        })
        .collect();
    let kept = kept_evidence(db).await?;
    if negatives(db, rpc, graph, scan, &left, proven, kept, chunk, done).await? && !waiting {
        let Some(mut tx) = fenced(db, scan).await? else {
            return Ok(());
        };
        sqlx::query(
            "UPDATE shop.curation_attestation SET negatives_at = timezone('UTC', now()) \
             WHERE network = $1 AND scan_id = $2",
        )
        .bind(net)
        .bind(scan.id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

/// The RPC's log at `c`'s position, if it is `c`'s event: its block, its log
/// index, its collection and kind, and the stored event's decoded fields.
/// With `block_hash`, the log's block must also be that one. Otherwise why
/// not: the log missing, or what in it contradicts the event.
fn log_of_candidate<'l>(
    c: &Candidate,
    logs: &'l [Value],
    block_hash: Option<&str>,
) -> Result<&'l Value, String> {
    let at = format!("block {} log index {}", c.block_number, c.log_index);
    let Some(log) = logs
        .iter()
        .find(|l| hex_field(l, "logIndex") == Some(i64::from(c.log_index)))
    else {
        return Err(format!(
            "missing: the chain has no curation log of {} at {at}",
            c.collection
        ));
    };
    let mut differs: Vec<String> = Vec::new();
    if hex_field(log, "blockNumber") != Some(c.block_number) {
        differs.push(format!("block number {}", log["blockNumber"]));
    }
    if let Some(h) = block_hash {
        let got = log.get("blockHash").and_then(Value::as_str);
        if !got.is_some_and(|b| b.eq_ignore_ascii_case(h)) {
            differs.push(format!(
                "block hash {}, the subgraph's {h}",
                got.unwrap_or("none")
            ));
        }
    }
    let topic = log
        .get("topics")
        .and_then(|t| t.get(0))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    if topic != tx_kind_topic(&c.kind) {
        differs.push(format!(
            "topic {}, not {}'s",
            topic.as_deref().unwrap_or("none"),
            c.kind
        ));
    }
    let decoded: Option<CollectionEvent> = serde_json::from_value::<RpcLog>(log.clone())
        .ok()
        .and_then(|l| decode_curation_log(&l, c.block_time).ok().flatten());
    match decoded {
        None => differs.push("a payload that decodes to no collection event".into()),
        Some(d) => {
            if d.contract_address != c.collection {
                differs.push(format!(
                    "emitter {}, the event's {}",
                    d.contract_address, c.collection
                ));
            }
            if d.kind != c.kind {
                differs.push(format!("kind {}, the event's {}", d.kind, c.kind));
            }
            if d.item_id != c.item_id
                || d.flag != c.flag
                || d.content_hash != c.content_hash
                || d.metadata != c.metadata
            {
                differs.push(format!(
                    "payload (item {:?}, flag {:?}, content hash {:?}), the event's (item {:?}, flag {:?}, content hash {:?})",
                    d.item_id, d.flag, d.content_hash, c.item_id, c.flag, c.content_hash
                ));
            }
        }
    }
    if differs.is_empty() {
        Ok(log)
    } else {
        Err(format!(
            "contradicts: the chain's log at {at} has {}",
            differs.join("; ")
        ))
    }
}

/// Each event's log evidence, kept across attempts: the transaction (hash,
/// index in its block) its log at its position gave, once that log passed
/// every check, by event position. The candidate it was checked against is
/// kept with it in the database ([`checked_identity`]), where the write of
/// a row confirmed from it requires that candidate.
type Kept = HashMap<(i64, i32), (String, i32)>;

/// What a confirmation learned besides its verdicts: evidence to keep
/// (events whose log passed every check but whose transaction was not read,
/// each with the version of the event it was checked against) and kept
/// evidence to forget (a position that no longer holds that transaction, so
/// the log is read again).
#[derive(Default)]
struct Evidence<'c> {
    keep: Vec<(&'c Candidate, (String, i32))>,
    forget: Vec<(i64, i32)>,
}

/// `requests` through [`curation_envelopes`], `width` at a time: the round's
/// size bounds every send, so at one each request goes plain and alone, and
/// an endpoint without batches still completes one per call.
async fn sent(
    rpc: &Rpc<'_>,
    requests: &[(&str, Value)],
    width: usize,
    deadline: Instant,
    cap: Duration,
) -> Vec<Reply> {
    let mut replies = Vec::with_capacity(requests.len());
    for group in requests.chunks(width.max(1)) {
        replies.extend(curation_envelopes(rpc, group, deadline.into_std(), cap).await);
    }
    replies
}

/// The block logs and the transactions behind `wanted` (each candidate with
/// the hash it must carry, if known, and the block hash its log must sit
/// in, if known), read through the walk's RPC before `deadline`, `width`
/// requests a send, each waiting `cap` at most: per candidate, the
/// transaction's hash, index and what it is to the committee
/// ([`curations::committee_call`]), or why not. An event with `kept`
/// evidence (of its version, and of the hash it must carry) skips its log
/// and reads only its transaction; one whose log is read but not its
/// transaction gives evidence to keep, so every completed request counts.
async fn confirm<'c>(
    rpc: &Rpc<'_>,
    wanted: &[(&'c Candidate, Option<&str>, Option<&str>)],
    kept: &Kept,
    width: usize,
    deadline: Instant,
    cap: Duration,
) -> (
    Vec<Result<(String, i32, Committee, bool), Verdict>>,
    Evidence<'c>,
) {
    let topics: Vec<String> = curations::TX_KINDS
        .iter()
        .filter_map(|k| tx_kind_topic(k))
        .collect();
    // Kept evidence of another hash than the one the candidate must carry
    // is no evidence for it. Which candidate it was checked against, the
    // write requires ([`save`]).
    let usable = |c: &Candidate, hash: Option<&str>| {
        kept.get(&(c.block_number, c.log_index))
            .filter(|(h, _)| hash.is_none_or(|a| a.eq_ignore_ascii_case(h)))
    };
    let mut evidence = Evidence::default();
    let mut blocks: BTreeMap<i64, BTreeSet<String>> = BTreeMap::new();
    for (c, hash, _) in wanted {
        if usable(c, *hash).is_none() {
            blocks
                .entry(c.block_number)
                .or_default()
                .insert(c.collection.clone());
        }
    }
    let requests: Vec<(&str, Value)> = blocks
        .iter()
        .map(|(block, addresses)| {
            let at = format!("0x{block:x}");
            ("eth_getLogs", json!([{ "fromBlock": at, "toBlock": at, "address": addresses, "topics": [topics] }]))
        })
        .collect();
    let logs: HashMap<i64, Reply> = blocks
        .keys()
        .copied()
        .zip(sent(rpc, &requests, width, deadline, cap).await)
        .collect();
    // Each event's transaction (hash, index) and whether it was kept.
    let mut placed: Vec<Result<(String, i32, bool), Verdict>> = Vec::with_capacity(wanted.len());
    for (c, hash, block_hash) in wanted {
        if let Some((h, i)) = usable(c, *hash) {
            placed.push(Ok((h.clone(), *i, true)));
            continue;
        }
        placed.push(match logs.get(&c.block_number) {
            // No log at all for the block's collections: a backend that lags
            // or has pruned the block gives this too, so evidence missing,
            // not a contradiction (a block whose logs come without this one
            // is a `missing:` disagreement).
            Some(Reply::Answer(Value::Array(list))) if list.is_empty() => Err(Verdict::Absent),
            Some(Reply::Answer(Value::Array(list))) => {
                match log_of_candidate(c, list, *block_hash) {
                    Ok(log) => {
                        let found = log
                            .get("transactionHash")
                            .and_then(Value::as_str)
                            .map(str::to_ascii_lowercase)
                            .filter(|h| is_tx_hash(h));
                        let index =
                            hex_field(log, "transactionIndex").and_then(|i| i32::try_from(i).ok());
                        match (found, index, *hash) {
                            (Some(found), Some(index), None) => Ok((found, index, false)),
                            (Some(found), Some(index), Some(h)) if h == found => {
                                Ok((found, index, false))
                            }
                            (Some(found), Some(_), Some(h)) => Err(Verdict::Disagreed(format!(
                                "contradicts: the chain's log at block {} log index {} is in transaction {found}; the subgraph's curation names {h}",
                                c.block_number, c.log_index
                            ))),
                            // A log given without its transaction is
                            // evidence missing, not a contradiction.
                            _ => Err(Verdict::Unsettled),
                        }
                    }
                    Err(why) => Err(Verdict::Disagreed(why)),
                }
            }
            Some(Reply::Untried) => Err(Verdict::Untried),
            Some(Reply::Answer(_) | Reply::Malformed | Reply::Failed) | None => Err(Verdict::Unsettled),
        });
    }
    let positions: BTreeSet<(i64, i32)> = wanted
        .iter()
        .zip(&placed)
        .filter_map(|((c, ..), p)| p.as_ref().ok().map(|(_, i, _)| (c.block_number, *i)))
        .collect();
    let requests: Vec<(&str, Value)> = positions
        .iter()
        .map(|(b, i)| {
            (
                "eth_getTransactionByBlockNumberAndIndex",
                json!([format!("0x{b:x}"), format!("0x{i:x}")]),
            )
        })
        .collect();
    let answers: HashMap<(i64, i32), Reply> = positions
        .iter()
        .copied()
        .zip(sent(rpc, &requests, width, deadline, cap).await)
        .collect();
    let mut outcomes = Vec::with_capacity(wanted.len());
    for ((c, ..), p) in wanted.iter().zip(placed) {
        let (hash, index, was_kept) = match p {
            Ok(p) => p,
            Err(v) => {
                outcomes.push(Err(v));
                continue;
            }
        };
        let event = (c.block_number, c.log_index);
        outcomes.push(match answers.get(&(c.block_number, index)) {
            Some(Reply::Answer(tx)) => {
                let shown = tx.get("hash").and_then(Value::as_str);
                match (shown, tx.get("from").and_then(Value::as_str), tx.get("input").and_then(Value::as_str)) {
                    (Some(h), Some(from), Some(input)) if h.eq_ignore_ascii_case(&hash) => {
                        match curations::committee_call(from, input) {
                            Some(call) => Ok((hash, index, call, was_kept)),
                            // A sender or an input not well-formed proves
                            // nothing: evidence missing.
                            None => Err(Verdict::Unsettled),
                        }
                    }
                    // Another transaction, or none, at a kept position: the
                    // position is forgotten and the log read again.
                    _ if was_kept && !shown.is_some_and(|h| h.eq_ignore_ascii_case(&hash)) => {
                        evidence.forget.push(event);
                        Err(Verdict::Unsettled)
                    }
                    (Some(h), ..) if !h.eq_ignore_ascii_case(&hash) => {
                        Err(Verdict::Disagreed(format!(
                            "contradicts: the chain's transaction at block {} index {index} is {h}; the log at log index {} names {hash}",
                            c.block_number, c.log_index
                        )))
                    }
                    _ => Err(Verdict::Unsettled),
                }
            }
            // Not answered: the log's evidence is kept for the next try.
            reply => {
                if !was_kept {
                    evidence.keep.push((*c, (hash, index)));
                }
                match reply {
                    Some(Reply::Untried) => Err(Verdict::Untried),
                    _ => Err(Verdict::Unsettled),
                }
            }
        });
    }
    (outcomes, evidence)
}

/// Confirms each attested candidate: the transaction the subgraph names,
/// and its curator.
async fn confirm_attested<'c>(
    rpc: &Rpc<'_>,
    matched: &[(&'c Candidate, Attestation)],
    kept: &Kept,
    width: usize,
    deadline: Instant,
    cap: Duration,
) -> (Vec<(&'c Candidate, Verdict)>, Evidence<'c>) {
    let wanted: Vec<(&Candidate, Option<&str>, Option<&str>)> = matched
        .iter()
        .map(|(c, a)| (*c, Some(a.tx_hash.as_str()), None))
        .collect();
    let (read, evidence) = confirm(rpc, &wanted, kept, width, deadline, cap).await;
    let verdicts = matched
        .iter()
        .zip(read)
        .map(|((c, a), r)| {
            let verdict = match r {
                Ok((tx_hash, tx_index, Committee::Curator(curator), from_kept))
                    if curator == a.curator =>
                {
                    Verdict::Confirmed {
                        tx_hash,
                        tx_index,
                        curator: Some(curator),
                        from_kept,
                    }
                }
                Ok((tx_hash, _, Committee::Curator(curator), _)) => Verdict::Disagreed(format!(
                    "contradicts: the chain's transaction {tx_hash} gives curator {curator}; the subgraph's curation {} names {}",
                    a.id, a.curator
                )),
                Ok((tx_hash, _, Committee::NotCalled, _)) => Verdict::Disagreed(format!(
                    "contradicts: the chain's transaction {tx_hash} calls no committee function; the subgraph's curation {} names {}",
                    a.id, a.curator
                )),
                Ok((tx_hash, _, Committee::Undecodable, _)) => Verdict::Disagreed(format!(
                    "malformed: the chain's transaction {tx_hash} calls the committee but names no curator the rule can read; the subgraph's curation {} names {}",
                    a.id, a.curator
                )),
                Err(v) => v,
            };
            (*c, verdict)
        })
        .collect();
    (verdicts, evidence)
}

/// The candidates the subgraph has no curation for: confirmed against the
/// subgraph's own block hash at each event's height, from the pinned
/// deployment without indexing errors ([`meta_hash`]); an event whose height
/// that does not prove stays unknown, deferred. Only a well-formed
/// transaction calling no committee function proves a negative. `chunk`
/// blocks a round ([`META_BATCH`] at most), each saved as it completes. A
/// height the subgraph proved is kept for the scan
/// (`shop.curation_attestation_height`, `proven` as read) as soon as it is
/// read, and so is each event's checked log (`kept`, [`Evidence`]), so an
/// attempt cut after either goes on from it: every step a slow endpoint
/// completes is kept. Whether every one was settled.
#[allow(
    clippy::too_many_arguments,
    reason = "one attempt's inputs and its tally"
)]
async fn negatives(
    db: Db<'_>,
    rpc: &Rpc<'_>,
    graph: Budgeted<'_>,
    scan: &Scan,
    left: &[&Candidate],
    mut proven: HashMap<i64, String>,
    mut kept: Kept,
    chunk: &mut i64,
    done: &mut Attested,
) -> anyhow::Result<bool> {
    let blocks: Vec<i64> = left
        .iter()
        .map(|c| c.block_number)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut settled = true;
    let mut at = 0;
    // Heights refused alone, and heights proven, this attempt: a subgraph
    // that refuses every height it is asked alone is down (a gateway
    // outage answers errors too), not missing those heights, unless it has
    // proven heights of this scan before (kept, `proven` as read): then the
    // refused ones are its own, each waiting its events' backoff.
    let proven_before = proven.len();
    let (mut refused_alone, mut proven_now) = (0, 0);
    let outage = |refused_alone: usize, proven_now: usize| {
        anyhow::ensure!(
            refused_alone < 2 || proven_now > 0 || proven_before > 0,
            "the subgraph refused all {refused_alone} heights it was asked alone, and has proven none for this scan"
        );
        Ok(())
    };
    while at < blocks.len() {
        if Instant::now() >= db.calls_end {
            outage(refused_alone, proven_now)?;
            return Ok(false);
        }
        let size = usize::try_from(*chunk).unwrap_or(1).clamp(1, META_BATCH);
        let batch = &blocks[at..(at + size).min(blocks.len())];
        at += batch.len();
        let asked: Vec<i64> = batch
            .iter()
            .copied()
            .filter(|b| !proven.contains_key(b))
            .collect();
        let mut unproven: Vec<String> = Vec::new();
        if !asked.is_empty() {
            let fields: Vec<String> = asked
                .iter()
                .map(|b| {
                    format!(
                        "b{b}: _meta(block: {{ number: {b} }}) {{ deployment hasIndexingErrors block {{ number hash }} }}"
                    )
                })
                .collect();
            match graph
                .call(&format!("{{ {} }}", fields.join(" ")), json!({}))
                .await
            {
                Ok(data) => {
                    let mut fresh: Vec<(i64, String)> = Vec::new();
                    for b in &asked {
                        match meta_hash(&data[format!("b{b}")], *b, scan) {
                            Ok(hash) => fresh.push((*b, hash)),
                            Err(why) => unproven.push(format!("{b}: {why}")),
                        }
                    }
                    if !keep_heights(db, scan, &fresh).await? {
                        return Ok(false);
                    }
                    proven_now += fresh.len();
                    proven.extend(fresh);
                }
                // A refusal of several heights proves none and condemns
                // none: the round is halved, and kept so, until a refused
                // height is asked alone.
                Err(e) if e.is::<GraphRefused>() && asked.len() > 1 => {
                    let half = i64::try_from(asked.len() / 2).unwrap_or(1).max(1);
                    if save(db, scan, &[], half, &Evidence::default())
                        .await?
                        .is_none()
                    {
                        return Ok(false);
                    }
                    *chunk = half;
                    at -= batch.len();
                    continue;
                }
                // Refused alone: that height is unprovable for now, so its
                // events wait their own backoff and the rest go on. An
                // errored answer proves nothing.
                Err(e) if e.is::<GraphRefused>() => {
                    refused_alone += 1;
                    unproven.extend(asked.iter().map(|b| format!("{b}: {e:#}")));
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(first) = unproven.first() {
            tracing::warn!(
                blocks = unproven.len(),
                first = %first,
                "collections matic: the subgraph does not prove its block at a negative's height; its events stay unknown"
            );
        }
        let hashes = &proven;
        let in_batch: Vec<&Candidate> = left
            .iter()
            .filter(|c| batch.binary_search(&c.block_number).is_ok())
            .copied()
            .collect();
        let wanted: Vec<(&Candidate, Option<&str>, Option<&str>)> = in_batch
            .iter()
            .filter_map(|c| Some((*c, None, Some(hashes.get(&c.block_number)?.as_str()))))
            .collect();
        let (read, evidence) = confirm(
            rpc,
            &wanted,
            &kept,
            width(*chunk),
            db.calls_end,
            db.call_cap,
        )
        .await;
        let mut verdicts: Vec<(&Candidate, Verdict)> = in_batch
            .iter()
            .filter(|c| !hashes.contains_key(&c.block_number))
            .map(|c| (*c, Verdict::Unsettled))
            .collect();
        verdicts.extend(wanted.iter().zip(read).map(|((c, ..), r)| {
            let verdict = match r {
                Ok((tx_hash, tx_index, Committee::NotCalled, from_kept)) => Verdict::Confirmed {
                    tx_hash,
                    tx_index,
                    curator: None,
                    from_kept,
                },
                Ok((tx_hash, _, Committee::Curator(curator), _)) => Verdict::Disagreed(format!(
                    "contradicts: the chain's transaction {tx_hash} gives curator {curator}; the subgraph at block {} has no curation of this event",
                    scan.block_number
                )),
                Ok((tx_hash, _, Committee::Undecodable, _)) => Verdict::Disagreed(format!(
                    "malformed: the chain's transaction {tx_hash} calls the committee but names no curator the rule can read; the subgraph at block {} has no curation of this event",
                    scan.block_number
                )),
                Err(v) => v,
            };
            (*c, verdict)
        }));
        if verdicts
            .iter()
            .any(|(_, v)| matches!(v, Verdict::Unsettled | Verdict::Untried))
        {
            settled = false;
        }
        let next = next_chunk(*chunk, batch.len(), &verdicts);
        let Some(saved) = save(db, scan, &verdicts, next, &evidence).await? else {
            return Ok(false);
        };
        // A confirmation the write refused (its stored event or its kept
        // evidence no longer the one confirmed) is not settled: the next
        // attempt reads it again, its kept evidence dropped.
        let confirmed = verdicts
            .iter()
            .filter(|(_, v)| matches!(v, Verdict::Confirmed { .. }))
            .count();
        if saved.written < confirmed || saved.still_absent > 0 {
            settled = false;
        }
        remember(&mut kept, &verdicts, evidence);
        *chunk = next;
        done.negatives += saved.written;
        done.disagreed += saved.disputed;
    }
    outage(refused_alone, proven_now)?;
    Ok(settled)
}

/// The log evidence kept for the scan ([`Kept`]).
async fn kept_evidence(db: Db<'_>) -> anyhow::Result<Kept> {
    let mut tx = db.begin().await?;
    let rows: Vec<(i64, i32, String, i32)> = sqlx::query_as(
        "SELECT block_number, log_index, tx_hash, tx_index \
         FROM shop.curation_attestation_log WHERE network = $1",
    )
    .bind(ChainNet::Matic.db_name())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(b, l, h, i)| ((b, l), (h, i)))
        .collect())
}

/// `kept` after a save of `verdicts` and `evidence`: what was kept added,
/// what was forgotten or settled (confirmed, disputed) dropped.
fn remember(kept: &mut Kept, verdicts: &[(&Candidate, Verdict)], evidence: Evidence<'_>) {
    for (c, v) in verdicts {
        if matches!(v, Verdict::Confirmed { .. } | Verdict::Disagreed(_)) {
            kept.remove(&(c.block_number, c.log_index));
        }
    }
    for event in evidence.forget {
        kept.remove(&event);
    }
    kept.extend(
        evidence
            .keep
            .into_iter()
            .map(|(c, tx)| ((c.block_number, c.log_index), tx)),
    );
}

/// Keeps the heights the subgraph proved (height, block hash) for the scan,
/// in one transaction fenced by the scan and the walk ([`fenced`]); a
/// height kept already keeps its hash. `false`, with nothing written, when
/// the scan or the walk moved.
async fn keep_heights(db: Db<'_>, scan: &Scan, proven: &[(i64, String)]) -> anyhow::Result<bool> {
    if proven.is_empty() {
        return Ok(true);
    }
    let Some(mut tx) = fenced(db, scan).await? else {
        return Ok(false);
    };
    sqlx::query(
        "INSERT INTO shop.curation_attestation_height (network, block_number, block_hash) \
         SELECT $1, u.b, u.h FROM UNNEST($2::bigint[], $3::text[]) AS u(b, h) \
         ON CONFLICT (network, block_number) DO NOTHING",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(proven.iter().map(|(b, _)| *b).collect::<Vec<_>>())
    .bind(proven.iter().map(|(_, h)| h.as_str()).collect::<Vec<_>>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// One staged event as read: its position, then its curation ids, hashes,
/// curators, block times and approvals, in id order.
type StagedRow = (
    i64,
    i32,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<i64>,
    Vec<bool>,
);

/// One attestation the scan staged for an event, with the event it matched
/// (its block time and approval).
struct StagedAttestation {
    id: String,
    tx_hash: String,
    curator: String,
    timestamp: i64,
    is_approved: bool,
}

/// What the scan staged for one event.
type Staged = Vec<StagedAttestation>;

/// The staged events the scan still covers ([`covered`]) with no row, no
/// disagreement of this scan, and no deferral still running, but those in
/// `tried`: at most `limit`, the least tried first, each with every
/// attestation the scan staged for it.
async fn staged_due(
    db: Db<'_>,
    scan: &Scan,
    limit: i64,
    tried: &[(i64, i32)],
) -> anyhow::Result<Vec<((i64, i32), Staged)>> {
    let mut tx = db.begin().await?;
    let rows: Vec<StagedRow> = sqlx::query_as(
        "SELECT s.block_number, s.log_index, array_agg(s.curation_id ORDER BY s.curation_id), \
                array_agg(s.tx_hash ORDER BY s.curation_id), array_agg(s.curator ORDER BY s.curation_id), \
                array_agg(s.block_time ORDER BY s.curation_id), array_agg(s.is_approved ORDER BY s.curation_id) \
         FROM shop.curation_attestation_staged s \
         LEFT JOIN shop.curation_attestation_retry r ON r.network = s.network \
              AND r.block_number = s.block_number AND r.log_index = s.log_index \
         WHERE s.network = $1 \
           AND EXISTS (SELECT 1 FROM shop.curation_attestation_covered v WHERE v.network = s.network \
                       AND v.scan_id = $2 AND v.block_number = s.block_number AND v.log_index = s.log_index) \
           AND NOT EXISTS (SELECT 1 FROM shop.collection_event_tx x WHERE x.network = s.network \
                           AND x.block_number = s.block_number AND x.log_index = s.log_index) \
           AND NOT EXISTS (SELECT 1 FROM shop.curation_disagreement d WHERE d.network = s.network \
                           AND d.block_number = s.block_number AND d.log_index = s.log_index \
                           AND d.scan_id = $2) \
           AND (r.retry_after IS NULL OR r.retry_after <= timezone('UTC', now())) \
           AND NOT EXISTS (SELECT 1 FROM UNNEST($4::bigint[], $5::int[]) AS t(b, l) \
                           WHERE t.b = s.block_number AND t.l = s.log_index) \
         GROUP BY s.block_number, s.log_index, r.attempts \
         ORDER BY coalesce(r.attempts, 0), s.block_number, s.log_index LIMIT $3",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(scan.id)
    .bind(limit)
    .bind(tried.iter().map(|(b, _)| *b).collect::<Vec<_>>())
    .bind(tried.iter().map(|(_, l)| *l).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|(b, l, ids, hashes, curators, times, approvals)| {
            let seen = ids
                .into_iter()
                .zip(hashes)
                .zip(curators)
                .zip(times)
                .zip(approvals)
                .map(
                    |((((id, tx_hash), curator), timestamp), is_approved)| StagedAttestation {
                        id,
                        tx_hash,
                        curator,
                        timestamp,
                        is_approved,
                    },
                )
                .collect();
            ((b, l), seen)
        })
        .collect())
}

/// Stages a page's attestations, records the disagreements its matching
/// found and saves the scan's progress (`progress`), in one transaction
/// fenced by the scan and the walk ([`fenced`]). Staging writes nothing a
/// reader sees, and only for a candidate the scan still covers as it
/// matched it. The disagreements recorded, or `None`, with nothing
/// written, when the scan or the walk moved.
async fn stage(
    db: Db<'_>,
    progress: &Scan,
    staged: &[(&Candidate, Attestation)],
    verdicts: &[(&Candidate, Verdict)],
) -> anyhow::Result<Option<usize>> {
    let net = ChainNet::Matic.db_name();
    let Some(mut tx) = fenced(db, progress).await? else {
        return Ok(None);
    };
    if !staged.is_empty() {
        sqlx::query(concat!(
            "INSERT INTO shop.curation_attestation_staged \
                 (network, block_number, log_index, curation_id, tx_hash, curator, block_time, is_approved) \
             SELECT $1, u.b, u.l, u.id, u.h, u.c, u.t, u.a \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::text[], $6::text[], $7::bigint[], $8::bool[], \
                         $9::text[]) AS u(b, l, id, h, c, t, a, d) \
             WHERE ", covered_as_judged!("$10"), " \
             ON CONFLICT (network, block_number, log_index, curation_id) DO NOTHING"
        ))
        .bind(net)
        .bind(staged.iter().map(|(c, _)| c.block_number).collect::<Vec<_>>())
        .bind(staged.iter().map(|(c, _)| c.log_index).collect::<Vec<_>>())
        .bind(staged.iter().map(|(_, a)| a.id.as_str()).collect::<Vec<_>>())
        .bind(staged.iter().map(|(_, a)| a.tx_hash.as_str()).collect::<Vec<_>>())
        .bind(staged.iter().map(|(_, a)| a.curator.as_str()).collect::<Vec<_>>())
        .bind(staged.iter().map(|(_, a)| a.timestamp).collect::<Vec<_>>())
        .bind(staged.iter().map(|(_, a)| a.is_approved).collect::<Vec<_>>())
        .bind(staged.iter().map(|(c, _)| checked_identity(c)).collect::<Vec<_>>())
        .bind(progress.id)
        .execute(&mut *tx)
        .await?;
    }
    let disputed = record_disagreements(&mut tx, progress, verdicts).await?;
    sqlx::query(
        "UPDATE shop.curation_attestation SET last_id = $2, \
                finished_at = CASE WHEN $3 THEN timezone('UTC', now()) END \
         WHERE network = $1 AND scan_id = $4",
    )
    .bind(net)
    .bind(&progress.last_id)
    .bind(progress.finished)
    .bind(progress.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    log_disagreements(&disputed);
    Ok(Some(disputed.len()))
}

/// One disagreement per event: the reasons a batch gives it, joined.
fn by_event<'c>(
    verdicts: &[(&'c Candidate, Verdict)],
) -> BTreeMap<(i64, i32), (&'c Candidate, String)> {
    let mut out: BTreeMap<(i64, i32), (&Candidate, String)> = BTreeMap::new();
    for (c, v) in verdicts {
        if let Verdict::Disagreed(why) = v {
            out.entry((c.block_number, c.log_index))
                .and_modify(|(_, all)| {
                    if !all.contains(why.as_str()) {
                        all.push_str("; ");
                        all.push_str(why);
                    }
                })
                .or_insert((*c, why.clone()));
        }
    }
    out
}

/// Records each disagreement of `verdicts` under `scan`, one row per event
/// (an event seen again keeps one, with its latest reason and scan), and
/// drops its deferral: only for a candidate the scan still covers as it was
/// judged ([`covered`]), and not for one that has its row (written by
/// another attempt meanwhile): a row stands, as a dispute does. The
/// disagreements recorded.
async fn record_disagreements<'c>(
    tx: &mut PgConnection,
    scan: &Scan,
    verdicts: &[(&'c Candidate, Verdict)],
) -> anyhow::Result<Vec<(&'c Candidate, String)>> {
    let disagreed: Vec<(&Candidate, String)> = by_event(verdicts).into_values().collect();
    if disagreed.is_empty() {
        return Ok(disagreed);
    }
    let recorded: BTreeSet<(i64, i32)> = sqlx::query_as::<_, (i64, i32)>(concat!(
        "WITH recorded AS ( \
             INSERT INTO shop.curation_disagreement (network, block_number, log_index, reason, scan_id) \
             SELECT $1, u.b, u.l, u.r, $5 FROM UNNEST($2::bigint[], $3::int[], $4::text[], $6::text[]) AS u(b, l, r, d) \
             WHERE ", covered_as_judged!("$5"), " \
               AND ", without_row!(), " \
             ON CONFLICT (network, block_number, log_index) DO UPDATE SET reason = EXCLUDED.reason, \
                 scan_id = EXCLUDED.scan_id, seen_at = timezone('UTC', now()) \
             RETURNING block_number, log_index), \
         undeferred AS ( \
             DELETE FROM shop.curation_attestation_retry r USING recorded w \
             WHERE r.network = $1 AND r.block_number = w.block_number AND r.log_index = w.log_index) \
         SELECT block_number, log_index FROM recorded"
    ))
    .bind(ChainNet::Matic.db_name())
    .bind(disagreed.iter().map(|(c, _)| c.block_number).collect::<Vec<_>>())
    .bind(disagreed.iter().map(|(c, _)| c.log_index).collect::<Vec<_>>())
    .bind(disagreed.iter().map(|(_, r)| r.as_str()).collect::<Vec<_>>())
    .bind(scan.id)
    .bind(disagreed.iter().map(|(c, _)| checked_identity(c)).collect::<Vec<_>>())
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    Ok(disagreed
        .into_iter()
        .filter(|(c, _)| recorded.contains(&(c.block_number, c.log_index)))
        .collect())
}

fn log_disagreements(disagreed: &[(&Candidate, String)]) {
    for (c, why) in disagreed {
        tracing::warn!(
            block = c.block_number,
            log_index = c.log_index,
            collection = %c.collection,
            why,
            "collections matic: the subgraph and the chain disagree on a curation; no row is written"
        );
    }
}

/// What one save settled: rows written, disagreements recorded, and
/// absent events still deferred (their run short of [`ABSENT_AFTER`]).
struct Saved {
    written: usize,
    disputed: usize,
    still_absent: usize,
}

/// Settles `verdicts` in one transaction fenced by the scan and the walk
/// ([`fenced`]): each confirmed row written, resolved, if its stored event
/// is still the one confirmed (every field the confirmation compared, and
/// its block time), if the scan still covers that candidate ([`covered`]),
/// if this scan has not disputed it (a dispute is final within its scan; a
/// later scan's confirmation clears an earlier scan's dispute),
/// and, when its log came from kept evidence, if that kept row is still
/// there for this candidate (its position, transaction and checked
/// identity), with that event's disagreement and deferral cleared in the
/// same statement; each disagreement recorded, and each event whose
/// evidence was missing deferred (30 seconds, doubling, at most an hour),
/// for a covered candidate only, and not for one another attempt settled
/// meanwhile (disputed by this scan, or given its row); the run of empty
/// log answers extended for an absent one, with the same exceptions (a
/// disagreement instead, once the count written reaches [`ABSENT_AFTER`]),
/// and ended for any other read, fresh log evidence included;
/// the next round's size, `chunk`; and the log `evidence`: kept, or
/// forgotten along with that of every event settled. `None`, with nothing
/// written, when the scan or the walk moved.
async fn save(
    db: Db<'_>,
    scan: &Scan,
    verdicts: &[(&Candidate, Verdict)],
    chunk: i64,
    evidence: &Evidence<'_>,
) -> anyhow::Result<Option<Saved>> {
    let net = ChainNet::Matic.db_name();
    let Some(mut tx) = fenced(db, scan).await? else {
        return Ok(None);
    };
    sqlx::query(
        "UPDATE shop.curation_attestation SET confirm_chunk = $2 \
         WHERE network = $1 AND scan_id = $3 AND confirm_chunk <> $2",
    )
    .bind(net)
    .bind(i32::try_from(chunk)?)
    .bind(scan.id)
    .execute(&mut *tx)
    .await?;
    // The run of empty answers ([`Verdict::Absent`]) is extended first, under
    // the scan's lock: an absent event whose run, as written, reaches
    // [`ABSENT_AFTER`] is a `missing:` disagreement in this same transaction;
    // any other stays absent, deferred. Two attempts saving at once
    // serialize on the lock, so each decides on the count the other left.
    let absent: BTreeMap<(i64, i32), String> = verdicts
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Absent))
        .map(|(c, _)| ((c.block_number, c.log_index), checked_identity(c)))
        .collect();
    // An event another attempt settled meanwhile (disputed by this scan, or
    // given its row) is left out: its run and its deferral are over.
    let mut reached: BTreeSet<(i64, i32)> = BTreeSet::new();
    let mut pending: BTreeSet<(i64, i32)> = BTreeSet::new();
    if !absent.is_empty() {
        let runs: Vec<(i64, i32, i32)> = sqlx::query_as(concat!(
            "INSERT INTO shop.curation_attestation_absent AS a (network, block_number, log_index, reads) \
             SELECT $1, u.b, u.l, 1 FROM UNNEST($2::bigint[], $3::int[], $4::text[]) AS u(b, l, d) \
             WHERE ", covered_as_judged!("$5"), " \
               AND ", not_disputed_by!("$5"), " \
               AND ", without_row!(), " \
             ON CONFLICT (network, block_number, log_index) DO UPDATE SET reads = a.reads + 1 \
             RETURNING block_number, log_index, reads"
        ))
        .bind(net)
        .bind(absent.keys().map(|(b, _)| *b).collect::<Vec<_>>())
        .bind(absent.keys().map(|(_, l)| *l).collect::<Vec<_>>())
        .bind(absent.values().collect::<Vec<_>>())
        .bind(scan.id)
        .fetch_all(&mut *tx)
        .await?;
        for (b, l, reads) in runs {
            if reads >= ABSENT_AFTER {
                reached.insert((b, l));
            } else {
                pending.insert((b, l));
            }
        }
    }
    let verdicts: Vec<(&Candidate, Verdict)> = verdicts
        .iter()
        .map(|(c, v)| match v {
            Verdict::Absent if reached.contains(&(c.block_number, c.log_index)) => (
                *c,
                Verdict::Disagreed(format!(
                    "missing: the chain answered no log for block {}'s collections in {ABSENT_AFTER} reads in a row; the event is not on the chain as stored, or the backend lacks the block",
                    c.block_number
                )),
            ),
            other => (*c, other.clone()),
        })
        .collect();
    // Only the absent events whose run was written, short of the threshold,
    // stay deferred.
    let still_absent = pending.len();
    let confirmed: Vec<(&Candidate, &str, i32, Option<&str>, bool)> = verdicts
        .iter()
        .filter_map(|(c, v)| match v {
            Verdict::Confirmed {
                tx_hash,
                tx_index,
                curator,
                from_kept,
            } => Some((
                *c,
                tx_hash.as_str(),
                *tx_index,
                curator.as_deref(),
                *from_kept,
            )),
            _ => None,
        })
        .collect();
    let mut written = 0;
    if !confirmed.is_empty() {
        // Confirmed under the strict rule (`committee_call`), a negative's NULL
        // curator included: `strict`, so the gate's check of NULL curators
        // resolved before that rule never reads them.
        let count: i64 = sqlx::query_scalar(concat!(
            "WITH written AS ( \
                 INSERT INTO shop.collection_event_tx (network, block_number, log_index, tx_hash, tx_index, resolved, curator, strict) \
                 SELECT $1, u.b, u.l, u.h, u.t, true, u.cur, true \
                 FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[], $7::text[], $8::text[], \
                             $9::text[], $10::bool[], $11::text[], $12::text[], $13::bigint[], $14::bool[], $15::text[]) \
                      AS u(b, l, h, t, cur, k, c, i, f, ch, m, bt, kept, d) \
                 WHERE EXISTS (SELECT 1 FROM shop.collection_event e \
                               WHERE e.network = $1 AND e.block_number = u.b AND e.log_index = u.l AND ", same_event!(), ") \
                   AND (NOT u.kept OR EXISTS (SELECT 1 FROM shop.curation_attestation_log g \
                                              WHERE g.network = $1 AND g.block_number = u.b AND g.log_index = u.l \
                                                AND g.tx_hash = u.h AND g.tx_index = u.t AND g.event_digest = u.d)) \
                   AND ", covered_as_judged!("$16"), " \
                   AND ", not_disputed_by!("$16"), " \
                 ON CONFLICT (network, block_number, log_index) DO NOTHING \
                 RETURNING block_number, log_index), \
             cleared AS ( \
                 DELETE FROM shop.curation_disagreement d USING written w \
                 WHERE d.network = $1 AND d.block_number = w.block_number AND d.log_index = w.log_index), \
             undeferred AS ( \
                 DELETE FROM shop.curation_attestation_retry r USING written w \
                 WHERE r.network = $1 AND r.block_number = w.block_number AND r.log_index = w.log_index) \
             SELECT count(*) FROM written"
        ))
        .bind(net)
        .bind(confirmed.iter().map(|(c, ..)| c.block_number).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.log_index).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(_, h, ..)| *h).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(_, _, t, ..)| *t).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(_, _, _, cur, _)| *cur).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.kind.as_str()).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.collection.as_str()).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.item_id.as_deref()).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.flag).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.content_hash.as_deref()).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.metadata.as_deref()).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| c.block_time).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(.., kept)| *kept).collect::<Vec<_>>())
        .bind(confirmed.iter().map(|(c, ..)| checked_identity(c)).collect::<Vec<_>>())
        .bind(scan.id)
        .fetch_one(&mut *tx)
        .await?;
        written = usize::try_from(count)?;
    }
    let disputed = record_disagreements(&mut tx, scan, &verdicts).await?;
    // An absent event another attempt settled meanwhile, or no longer
    // covered, is left out by the deferral's own clauses, as by the run's.
    let deferred: BTreeMap<(i64, i32), String> = verdicts
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Unsettled | Verdict::Absent))
        .map(|(c, _)| ((c.block_number, c.log_index), checked_identity(c)))
        .collect();
    if !deferred.is_empty() {
        sqlx::query(concat!(
            "INSERT INTO shop.curation_attestation_retry AS r (network, block_number, log_index, attempts, retry_after) \
             SELECT $1, u.b, u.l, 1, timezone('UTC', now()) + interval '30 seconds' \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[]) AS u(b, l, d) \
             WHERE ", covered_as_judged!("$5"), " \
               AND ", not_disputed_by!("$5"), " \
               AND ", without_row!(), " \
             ON CONFLICT (network, block_number, log_index) DO UPDATE SET attempts = r.attempts + 1, \
                 retry_after = timezone('UTC', now()) + least(interval '30 seconds' * power(2, least(r.attempts, 10)), interval '1 hour')"
        ))
        .bind(net)
        .bind(deferred.keys().map(|(b, _)| *b).collect::<Vec<_>>())
        .bind(deferred.keys().map(|(_, l)| *l).collect::<Vec<_>>())
        .bind(deferred.values().collect::<Vec<_>>())
        .bind(scan.id)
        .execute(&mut *tx)
        .await?;
    }
    // A read with any other outcome ends the run: a verdict other than
    // absent or not read ([`Verdict::Untried`]), and a log read this attempt,
    // forgotten here or kept below (in the statement that keeps it), whatever
    // its transaction read gave. One not read at all leaves it. An absent
    // event left out of its run because another attempt settled it meanwhile
    // (disputed it, or gave it its row) keeps the run row it had until the
    // next pin: nothing reads it while the dispute or the row stands.
    let ended: Vec<(i64, i32)> = verdicts
        .iter()
        .filter(|(_, v)| !matches!(v, Verdict::Absent | Verdict::Untried))
        .map(|(c, _)| (c.block_number, c.log_index))
        .chain(evidence.forget.iter().copied())
        .collect();
    if !ended.is_empty() {
        sqlx::query(
            "DELETE FROM shop.curation_attestation_absent a USING UNNEST($2::bigint[], $3::int[]) AS u(b, l) \
             WHERE a.network = $1 AND a.block_number = u.b AND a.log_index = u.l",
        )
        .bind(net)
        .bind(ended.iter().map(|(b, _)| *b).collect::<Vec<_>>())
        .bind(ended.iter().map(|(_, l)| *l).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    }
    let dropped: Vec<(i64, i32)> = verdicts
        .iter()
        .filter(|(_, v)| matches!(v, Verdict::Confirmed { .. } | Verdict::Disagreed(_)))
        .map(|(c, _)| (c.block_number, c.log_index))
        .chain(evidence.forget.iter().copied())
        .collect();
    if !dropped.is_empty() {
        sqlx::query(
            "DELETE FROM shop.curation_attestation_log g USING UNNEST($2::bigint[], $3::int[]) AS u(b, l) \
             WHERE g.network = $1 AND g.block_number = u.b AND g.log_index = u.l",
        )
        .bind(net)
        .bind(dropped.iter().map(|(b, _)| *b).collect::<Vec<_>>())
        .bind(dropped.iter().map(|(_, l)| *l).collect::<Vec<_>>())
        .execute(&mut *tx)
        .await?;
    }
    if !evidence.keep.is_empty() {
        // Kept only while the stored event is still the candidate its log
        // was checked against, with that candidate's checked identity, and
        // the scan still covers it; the log found ends the event's run of
        // empty answers in the same statement.
        let keep = &evidence.keep;
        sqlx::query(concat!(
            "WITH kept AS ( \
             INSERT INTO shop.curation_attestation_log (network, block_number, log_index, tx_hash, tx_index, event_digest) \
             SELECT $1, u.b, u.l, u.h, u.t, u.d \
             FROM UNNEST($2::bigint[], $3::int[], $4::text[], $5::int[], $6::text[], $7::text[], $8::text[], \
                         $9::bool[], $10::text[], $11::text[], $12::bigint[], $13::text[]) \
                  AS u(b, l, h, t, k, c, i, f, ch, m, bt, d) \
             JOIN shop.collection_event e ON e.network = $1 AND e.block_number = u.b AND e.log_index = u.l AND ",
            same_event!(),
            " WHERE ", covered_as_judged!("$14"), " \
             ON CONFLICT (network, block_number, log_index) DO UPDATE \
             SET tx_hash = EXCLUDED.tx_hash, tx_index = EXCLUDED.tx_index, event_digest = EXCLUDED.event_digest \
             RETURNING block_number, log_index) \
             DELETE FROM shop.curation_attestation_absent a USING kept k \
             WHERE a.network = $1 AND a.block_number = k.block_number AND a.log_index = k.log_index"
        ))
        .bind(net)
        .bind(keep.iter().map(|(c, _)| c.block_number).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.log_index).collect::<Vec<_>>())
        .bind(keep.iter().map(|(_, (h, _))| h.as_str()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(_, (_, i))| *i).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.kind.as_str()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.collection.as_str()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.item_id.as_deref()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.flag).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.content_hash.as_deref()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.metadata.as_deref()).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| c.block_time).collect::<Vec<_>>())
        .bind(keep.iter().map(|(c, _)| checked_identity(c)).collect::<Vec<_>>())
        .bind(scan.id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    log_disagreements(&disputed);
    Ok(Some(Saved {
        written,
        disputed: disputed.len(),
        still_absent,
    }))
}

/// How long one read of the repair's status serves `/v1/indexes`: its
/// counts scan the candidates' whole history (100 to 160 ms on mainnet's
/// volume), so the calls in that window share one read, and a call waits on
/// the read in flight instead of starting its own.
const STATUS_FOR: Duration = Duration::from_secs(30);

/// How long a status call may take, all of it on one deadline: the summary's
/// read, the wait on a read in flight, and a read of the history, each from
/// waiting for a connection to its last statement, every statement bounded
/// server side by the time left ([`bound`]). Past it, the counts are unknown.
const STATUS_WITHIN: Duration = Duration::from_secs(2);

/// How long a status read that failed (unknown counts) serves: a brief
/// stall is not reported for the whole [`STATUS_FOR`].
#[cfg(not(test))]
const STATUS_FAILED_FOR: Duration = Duration::from_secs(5);
#[cfg(test)]
const STATUS_FAILED_FOR: Duration = Duration::from_secs(1);

/// One database's last status read, when, and for how long it serves,
/// behind its own lock: a call waits on the read in flight for its database
/// only.
type StatusSlot = std::sync::Arc<tokio::sync::Mutex<Option<(Instant, Duration, Value)>>>;

/// The status slots, by database endpoint (host, port, socket) and name.
static STATUS: std::sync::LazyLock<std::sync::Mutex<HashMap<String, StatusSlot>>> =
    std::sync::LazyLock::new(Default::default);

/// The repair's state for `/v1/indexes`, within [`STATUS_WITHIN`] in all: the
/// gate's summary (`shop.curation_status`, [`summary`]), one row. Only a node
/// with no summary yet reads the history itself
/// ([`read_status_or_unknown`]), at most once every [`STATUS_FOR`] per
/// database (a read that failed, once every [`STATUS_FAILED_FOR`]), in what
/// is left of the call's time.
pub async fn status(pool: &PgPool) -> Value {
    let deadline = Instant::now() + STATUS_WITHIN;
    match tokio::time::timeout_at(deadline, summary(pool, deadline)).await {
        Ok(Ok(Some(status))) => return status,
        Ok(Ok(None)) => {}
        Ok(Err(e)) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "collections matic: the curation repair's status summary could not be read"
            );
            return unknown_status();
        }
        Err(_) => {
            tracing::warn!(
                "collections matic: the curation repair's status summary was not read within {STATUS_WITHIN:?}"
            );
            return unknown_status();
        }
    }
    let slot = STATUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(status_key(&pool.connect_options()))
        .or_default()
        .clone();
    let Ok(mut last) = tokio::time::timeout_at(deadline, slot.lock()).await else {
        tracing::warn!(
            "collections matic: the curation repair's status read in flight did not answer within {STATUS_WITHIN:?}"
        );
        return unknown_status();
    };
    if let Some((at, serves, status)) = last.as_ref()
        && at.elapsed() < *serves
    {
        return status.clone();
    }
    let (status, read) = read_status_or_unknown(pool, deadline).await;
    let serves = if read { STATUS_FOR } else { STATUS_FAILED_FOR };
    *last = Some((Instant::now(), serves, status.clone()));
    status
}

/// The database a pool's connections reach, as a status slot's key: the
/// endpoint (host, port, socket directory) and the database's name. With no
/// name given, the driver sends none and PostgreSQL connects to the
/// database named after the user, so that is the name.
fn status_key(options: &sqlx::postgres::PgConnectOptions) -> String {
    format!(
        "{}:{}{}/{}",
        options.get_host(),
        options.get_port(),
        options
            .get_socket()
            .map(|socket| format!(" {}", socket.display()))
            .unwrap_or_default(),
        options
            .get_database()
            .unwrap_or_else(|| options.get_username())
    )
}

/// [`read_status_or_unknown`] for tests, uncached, without whether it was
/// read.
#[cfg(test)]
pub(super) async fn read_status(pool: &PgPool) -> Value {
    read_status_or_unknown(pool, Instant::now() + STATUS_WITHIN)
        .await
        .0
}

/// The repair's state, read in one snapshot by `deadline` (the wait for a
/// connection included): the counts at or below the collections walk's
/// cursor, the disagreements, the deferred events, and the scan, and whether
/// it was read. A count it cannot read (in time) is unknown (null), never 0:
/// so is every count while the walk has no cursor.
async fn read_status_or_unknown(pool: &PgPool, deadline: Instant) -> (Value, bool) {
    let read = match tokio::time::timeout_at(deadline, status_snapshot(pool, deadline)).await {
        Ok(read) => read,
        Err(_) => Err(anyhow::anyhow!(
            "no answer within the call's {STATUS_WITHIN:?}"
        )),
    };
    match read {
        Ok(status) => (status, true),
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "collections matic: the curation repair's status could not be read"
            );
            (unknown_status(), false)
        }
    }
}

/// The status with every count unknown, and so `stale`: every answer
/// carries `stale`, `computedAt` and `ageSeconds`, whichever path gave it.
fn unknown_status() -> Value {
    json!({
        "through": null, "rowless": null, "unresolved": null, "unchecked": null,
        "unknownCollections": null, "reasons": null, "recheck": null,
        "disagreed": null, "deferred": null, "scan": null,
        "computedAt": null, "ageSeconds": null, "stale": true,
    })
}

async fn status_snapshot(pool: &PgPool, deadline: Instant) -> anyhow::Result<Value> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let counted = count(&mut tx, deadline).await?;
    tx.commit().await?;
    Ok(counted.json())
}

/// Everything the status counts, read on one snapshot: the collections
/// cursor (`through`), the [`curations::RepairCounts`] at or below it, the
/// disagreements, the deferred events (none with a dispute standing), the
/// scan, and the gate's check of curations resolved before the strict rule.
/// Each statement is bounded server side by the time left until `deadline`.
struct Counted {
    through: Option<i64>,
    counts: Option<curations::RepairCounts>,
    disagreed: i64,
    deferred: i64,
    scan: Option<Value>,
    settlement: Value,
}

async fn count(tx: &mut PgConnection, deadline: Instant) -> anyhow::Result<Counted> {
    bound_by(&mut *tx, deadline).await?;
    let cursor: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
        "SELECT last_block, chain_id FROM shop.chain_cursor WHERE indexer = 'collections' AND network = 'matic'",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let through = cursor.and_then(|(last_block, _)| last_block);
    let chain = cursor
        .and_then(|(_, chain_id)| chain_id)
        .unwrap_or_else(|| ChainNet::Matic.chain_id());
    let counts = match through {
        Some(through) => {
            bound_by(&mut *tx, deadline).await?;
            Some(curations::repair_counts(&mut *tx, chain, through).await?)
        }
        None => None,
    };
    bound_by(&mut *tx, deadline).await?;
    let (disagreed, deferred): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM shop.curation_disagreement WHERE network = 'matic'), \
                (SELECT count(*) FROM shop.curation_attestation_retry r WHERE r.network = 'matic' \
                    AND NOT EXISTS (SELECT 1 FROM shop.curation_disagreement d WHERE d.network = r.network \
                                    AND d.block_number = r.block_number AND d.log_index = r.log_index))",
    )
    .fetch_one(&mut *tx)
    .await?;
    bound_by(&mut *tx, deadline).await?;
    let scan = load_scan(&mut *tx).await?.map(|s| {
        json!({
            "id": s.id, "deployment": s.deployment, "block": s.block_number, "finished": s.finished,
            "negativesChecked": s.negatives_done,
        })
    });
    let settlement =
        super::collections_index::curation_settlement(&mut *tx, Some(deadline.into_std())).await?;
    Ok(Counted {
        through,
        counts,
        disagreed,
        deferred,
        scan,
        settlement,
    })
}

impl Counted {
    /// The status `/v1/indexes` serves from a read of the history, with no
    /// summary's time or age: every count unknown (null), and so `stale`,
    /// while the walk has no cursor.
    fn json(&self) -> Value {
        let (through, counts) = (self.through, self.counts);
        json!({
            "through": through,
            "rowless": counts.map(|c| c.rowless),
            "unresolved": counts.map(|c| c.unresolved),
            "unchecked": counts.map(|c| c.unchecked),
            "unknownCollections": counts.map(|c| c.unknown_collections),
            "reasons": through.map(|_| self.settlement["reasons"].clone()),
            "recheck": through.map(|_| self.settlement["recheck"].clone()),
            "disagreed": through.map(|_| self.disagreed),
            "deferred": through.map(|_| self.deferred),
            "scan": self.scan,
            "computedAt": null,
            "ageSeconds": null,
            "stale": counts.is_none(),
        })
    }
}

/// How often the gate rewrites the status summary, at most.
const SUMMARY_EVERY: Duration = Duration::from_secs(30);

/// How old a summary may be and still be served: past it, every count is
/// unknown, with the summary's time and age. Compared on the timestamps, to
/// the microsecond; only the age served (`ageSeconds`) is whole seconds.
const SUMMARY_STALE: Duration = Duration::from_secs(5 * 60);

/// How long one refresh of the summary may take, all of it on one deadline:
/// from waiting for a connection to its commit, every statement bounded
/// server side by the time left ([`bound`]).
const SUMMARY_WITHIN: Duration = Duration::from_secs(10);

/// Spawns the status summary's own job, `curation-status-summary`: a
/// fleet-wide periodic [`refresh_status`] every [`SUMMARY_EVERY`], apart from
/// the walk. The walk never waits for it, and an RPC outage that stops the
/// collections gate does not stop it, since the counts are the database's
/// alone. The job runner logs a pass that fails or panics, and the next one
/// runs on time: nothing but shutdown ends the job.
pub fn spawn_summary(jobs: &crate::jobs::Jobs, pool: PgPool) {
    spawn_summary_every(jobs, pool, SUMMARY_EVERY);
}

pub(super) fn spawn_summary_every(
    jobs: &crate::jobs::Jobs,
    pool: PgPool,
    every: Duration,
) -> tokio_util::sync::CancellationToken {
    jobs.spawn_periodic_leased(
        "curation-status-summary",
        crate::jobs::PeriodicCfg::every(every),
        move |_| {
            let pool = pool.clone();
            async move { refresh_status(&pool).await.map(|_| ()) }
        },
    )
}

/// The status summary of the walk as it stands, served as the status with
/// when it was counted (`computedAt`) and its age (`ageSeconds`), and every
/// count unknown (`stale`) once older than [`SUMMARY_STALE`] or counted on
/// another walk (a rewind, a new owner). `None` with no summary. Every
/// statement ends by `deadline`, server side ([`bound`]). It is served for
/// display only, as JSON: no decision reads it, and step B's refusal
/// ([`curations::RepairCounts::complete`]) counts live.
async fn summary(pool: &PgPool, deadline: Instant) -> anyhow::Result<Option<Value>> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    bound_by(&mut tx, deadline).await?;
    let walk = reads_token(&mut *tx, ChainNet::Matic).await?;
    bound_by(&mut tx, deadline).await?;
    let row = sqlx::query(
        "SELECT walk_owner, walk_epoch, \
                to_char(computed_at, 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS computed_at, \
                floor(extract(epoch FROM timezone('UTC', now()) - computed_at))::bigint AS age, \
                computed_at < timezone('UTC', now()) - make_interval(secs => $2) AS expired, \
                through, rowless, unresolved, unchecked, unknown_collections, disagreed, deferred, \
                reasons, recheck, scan \
         FROM shop.curation_status WHERE network = $1",
    )
    .bind(ChainNet::Matic.db_name())
    .bind(SUMMARY_STALE.as_secs_f64())
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let counted_on: (i64, i64) = (row.try_get("walk_owner")?, row.try_get("walk_epoch")?);
    let age: i64 = row.try_get("age")?;
    let computed_at: String = row.try_get("computed_at")?;
    let stale = walk != Some(counted_on) || row.try_get::<bool, _>("expired")?;
    let mut status = if stale {
        unknown_status()
    } else {
        json!({
            "through": row.try_get::<Option<i64>, _>("through")?,
            "rowless": row.try_get::<Option<i64>, _>("rowless")?,
            "unresolved": row.try_get::<Option<i64>, _>("unresolved")?,
            "unchecked": row.try_get::<Option<i64>, _>("unchecked")?,
            "unknownCollections": row.try_get::<Option<i64>, _>("unknown_collections")?,
            "reasons": row.try_get::<Option<Value>, _>("reasons")?,
            "recheck": row.try_get::<Option<Value>, _>("recheck")?,
            "disagreed": row.try_get::<Option<i64>, _>("disagreed")?,
            "deferred": row.try_get::<Option<i64>, _>("deferred")?,
            "scan": row.try_get::<Option<Value>, _>("scan")?,
        })
    };
    status["computedAt"] = json!(computed_at);
    status["ageSeconds"] = json!(age);
    status["stale"] = json!(stale);
    Ok(Some(status))
}

/// Rewrites the status summary (`shop.curation_status`), at most every
/// [`SUMMARY_EVERY`] on the same walk: its own job calls it
/// ([`spawn_summary`]). Everything is counted ([`count`]) and written in one
/// transaction on one snapshot, with the walk it was counted on; counting
/// the whole history may take its time here, off the public route, but all
/// of it within [`SUMMARY_WITHIN`]. Whether it wrote: not when the summary
/// is recent, when the walk has no cursor row, or when another worker
/// rewrote it meanwhile (that refresh stands).
pub(super) async fn refresh_status(pool: &PgPool) -> anyhow::Result<bool> {
    let deadline = Instant::now() + SUMMARY_WITHIN;
    tokio::time::timeout_at(deadline, refresh_status_by(pool, deadline))
        .await
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "the curation status summary was not refreshed within {SUMMARY_WITHIN:?}"
            ))
        })
}

fn refresh_conflict(error: &sqlx::Error) -> bool {
    matches!(
        error.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("40001" | "40P01")
    )
}

async fn refresh_status_by(pool: &PgPool, deadline: Instant) -> anyhow::Result<bool> {
    let net = ChainNet::Matic.db_name();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    // The summary is for display, and the next refresh counts it again, so
    // its commit waits for no synchronous standby: no timeout cuts that wait
    // short, and one cancelled there leaves the row committed locally anyway.
    sqlx::query("SET LOCAL synchronous_commit = local")
        .execute(&mut *tx)
        .await?;
    bound_by(&mut tx, deadline).await?;
    let Some(walk) = reads_token(&mut *tx, ChainNet::Matic).await? else {
        tx.rollback().await?;
        return Ok(false);
    };
    // Recent on this walk only: one counted on another (a rewind, a new
    // owner), which its readers serve as stale, is rewritten at once.
    bound_by(&mut tx, deadline).await?;
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM shop.curation_status \
                        WHERE network = $1 AND walk_owner = $3 AND walk_epoch = $4 \
                          AND computed_at > timezone('UTC', now()) - make_interval(secs => $2))",
    )
    .bind(net)
    .bind(SUMMARY_EVERY.as_secs_f64())
    .bind(walk.0)
    .bind(walk.1)
    .fetch_one(&mut *tx)
    .await?;
    if recent {
        tx.rollback().await?;
        return Ok(false);
    }
    if let Err(e) =
        curations::refresh_repair_debt(&mut tx, ChainNet::Matic.chain_id(), deadline.into_std())
            .await
    {
        // A concurrent refresh or source write owns the newer snapshot. Its
        // dirty marks will also be visible to readers before the next refresh.
        if refresh_conflict(&e) {
            tx.rollback().await?;
            return Ok(false);
        }
        return Err(e.into());
    }
    let counted = count(&mut tx, deadline).await?;
    bound_by(&mut tx, deadline).await?;
    let counts = counted.counts;
    let through = counted.through;
    let written = sqlx::query(
        "INSERT INTO shop.curation_status AS s (network, walk_owner, walk_epoch, computed_at, through, \
             rowless, unresolved, unchecked, unknown_collections, disagreed, deferred, reasons, recheck, scan) \
         VALUES ($1, $2, $3, timezone('UTC', now()), $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
         ON CONFLICT (network) DO UPDATE SET walk_owner = EXCLUDED.walk_owner, walk_epoch = EXCLUDED.walk_epoch, \
             computed_at = EXCLUDED.computed_at, through = EXCLUDED.through, rowless = EXCLUDED.rowless, \
             unresolved = EXCLUDED.unresolved, unchecked = EXCLUDED.unchecked, \
             unknown_collections = EXCLUDED.unknown_collections, disagreed = EXCLUDED.disagreed, \
             deferred = EXCLUDED.deferred, reasons = EXCLUDED.reasons, recheck = EXCLUDED.recheck, \
             scan = EXCLUDED.scan",
    )
    .bind(net)
    .bind(walk.0)
    .bind(walk.1)
    .bind(through)
    .bind(counts.map(|c| c.rowless))
    .bind(counts.map(|c| c.unresolved))
    .bind(counts.map(|c| c.unchecked))
    .bind(counts.map(|c| c.unknown_collections))
    .bind(through.map(|_| counted.disagreed))
    .bind(through.map(|_| counted.deferred))
    .bind(through.map(|_| counted.settlement["reasons"].clone()))
    .bind(through.map(|_| counted.settlement["recheck"].clone()))
    .bind(&counted.scan)
    .execute(&mut *tx)
    .await;
    // Another worker's refresh committed since this snapshot: it stands.
    // Under repeatable read the conflict surfaces here, at the write, and
    // never at the commit.
    match written {
        Ok(_) => {}
        Err(e) if refresh_conflict(&e) => {
            tx.rollback().await?;
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    }
    tx.commit().await?;
    Ok(true)
}

/// Whether a node must warn at startup that nothing repairs pre-upgrade
/// curations: it owns the Polygon catalogue and has no collections subgraph.
pub fn source_warning_due(owns_polygon: bool, subgraph_url: Option<&str>) -> bool {
    owns_polygon && subgraph_url.is_none_or(str::is_empty)
}

/// At startup, on a node [`source_warning_due`] picks: an error-level line
/// while row-less candidates remain, since nothing here can repair them
/// (the resolver repairs unresolved rows, and the gate checks unchecked ones,
/// over the RPC alone, so their counts are named only as context; the
/// posture change that drops the subgraph URLs must wait for
/// [`curations::RepairCounts::complete`]). The counts it logged.
pub async fn warn_without_source(pool: &PgPool) -> Option<curations::RepairCounts> {
    let mut conn = pool.acquire().await.ok()?;
    let chain = walked_chain(&mut conn).await.ok()?;
    let counts = curations::repair_counts(&mut conn, chain, i64::MAX)
        .await
        .ok()?;
    // Only row-less candidates are a debt that only a subgraph can pay: the
    // resolver reads an unresolved row's transaction over the RPC alone.
    (counts.rowless > 0).then(|| {
        tracing::error!(
            rowless = counts.rowless,
            unresolved = counts.unresolved,
            unchecked = counts.unchecked,
            collections = counts.unknown_collections,
            "collections matic: curations stay unknown and no collections subgraph is configured to repair them"
        );
        counts
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compare each page (including its payload and ordering) and all four
    // counters to a full replay on the very same database snapshot.
    async fn assert_projection(
        pool: &PgPool,
        chain: i64,
        through: i64,
        counts: [i64; 4],
        positions: &[(i64, i32)],
    ) {
        let start = curations::rescue_start(chain);
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await
            .unwrap();
        // Position expectations come from the original history rule. Fetch
        // their payloads independently of the repair query's page join.
        let mut expected = Vec::new();
        for &(offset, log_index) in positions {
            let block_number = start + offset;
            let row = sqlx::query(
                "SELECT contract_address, block_time, kind, item_id::text,
                flag, content_hash, metadata FROM shop.collection_event
                WHERE network = 'matic' AND block_number = $1 AND log_index = $2",
            )
            .bind(block_number)
            .bind(log_index)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            expected.push(Candidate {
                block_number,
                log_index,
                collection: row.get("contract_address"),
                block_time: row.get("block_time"),
                kind: row.get("kind"),
                item_id: row.get("item_id"),
                flag: row.get("flag"),
                content_hash: row.get("content_hash"),
                metadata: row.get("metadata"),
            });
        }
        for published in [false, true] {
            if published {
                curations::refresh_repair_debt(
                    &mut tx,
                    chain,
                    (Instant::now() + SUMMARY_WITHIN).into_std(),
                )
                .await
                .unwrap();
                let ready: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                    SELECT FROM shop.curation_repair_projection WHERE rescue_start = $1)
                    AND NOT EXISTS (SELECT FROM shop.curation_repair_dirty)
                    AND NOT EXISTS (SELECT FROM shop.curation_repair_dirty_receipt)",
                )
                .bind(start)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert!(ready);
            }
            let actual = curations::repair_counts(&mut tx, chain, through)
                .await
                .unwrap();
            assert_eq!(
                [
                    actual.rowless,
                    actual.unresolved,
                    actual.unchecked,
                    actual.unknown_collections
                ],
                counts
            );
            let mut pages = Vec::new();
            for limit in [0, 1, i64::MAX] {
                pages.push(
                    curations::rowless_candidates(&mut tx, chain, through, limit)
                        .await
                        .unwrap(),
                );
            }
            assert_eq!(pages[0], []);
            assert_eq!(pages[1], expected[..expected.len().min(1)]);
            assert_eq!(pages[2], expected);
            let mut replay = sqlx::Acquire::begin(&mut *tx).await.unwrap();
            sqlx::query("DELETE FROM shop.curation_repair_projection")
                .execute(&mut *replay)
                .await
                .unwrap();
            assert_eq!(
                curations::repair_counts(&mut replay, chain, through)
                    .await
                    .unwrap(),
                actual
            );
            for (limit, page) in [0, 1, i64::MAX].into_iter().zip(pages) {
                assert_eq!(
                    curations::rowless_candidates(&mut replay, chain, through, limit)
                        .await
                        .unwrap(),
                    page
                );
            }
            replay.rollback().await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    #[tokio::test]
    async fn curation_repair_projection_matches_history_through_settlement_and_rewind() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let start = curations::rescue_start(137);
        sqlx::query("INSERT INTO shop.collection_event
            (network, block_number, log_index, block_time, kind, contract_address, item_id, content_hash, metadata)
            SELECT 'matic', $1::bigint + b, l, 10, k, c, i, h, 'metadata' FROM (VALUES
            (-2,1,'set_approved','a',NULL,NULL), (-1,1,'add_item','a',1,'x'),
            (0,1,'rescue_item','b',NULL,NULL), (0,2,'set_approved','c',NULL,NULL),
            (1,1,'rescue_item','a',1,'x'), (1,2,'rescue_item','a',1,'y'),
            (1,3,'rescue_item','a',1,'y'), (2,1,'rescue_item','z',1,'z')) v(b,l,k,c,i,h)")
            .bind(start).execute(&pool).await.unwrap();
        assert_projection(
            &pool,
            137,
            start + 2,
            [3, 0, 0, 2],
            &[(-2, 1), (0, 1), (1, 2)],
        )
        .await;
        assert_projection(&pool, 137, start, [2, 0, 0, 2], &[(-2, 1), (0, 1)]).await;

        // Removing the original AddItem also removes the later candidate.
        sqlx::query("DELETE FROM shop.collection_event WHERE block_number=$1")
            .bind(start - 1)
            .execute(&pool)
            .await
            .unwrap();
        assert_projection(&pool, 137, start + 2, [2, 0, 0, 2], &[(-2, 1), (0, 1)]).await;
        sqlx::query("INSERT INTO shop.collection_event (network,block_number,log_index,block_time,
            kind,contract_address,item_id,content_hash) VALUES ('matic',$1,1,10,'add_item','a',1,'x')")
            .bind(start-1).execute(&pool).await.unwrap();
        assert_projection(
            &pool,
            137,
            start + 2,
            [3, 0, 0, 2],
            &[(-2, 1), (0, 1), (1, 2)],
        )
        .await;

        sqlx::query("INSERT INTO shop.collection_event_tx (network,block_number,log_index,tx_hash,tx_index,resolved)
            SELECT network,block_number,log_index,'0x'||repeat('a',64),0,block_number=$1
            FROM shop.collection_event WHERE (block_number,log_index) IN (($1,1),($1::bigint+1,2))")
            .bind(start).execute(&pool).await.unwrap();
        assert_projection(&pool, 137, start + 2, [1, 1, 1, 2], &[(-2, 1)]).await;
        sqlx::query("UPDATE shop.collection_event_tx SET resolved=true,strict=true")
            .execute(&pool)
            .await
            .unwrap();
        assert_projection(&pool, 137, start + 2, [1, 0, 0, 1], &[(-2, 1)]).await;

        // Rewind both receipts with their events; replay a different branch
        // at the same position. An earlier publication still sees its prefix.
        sqlx::query("DELETE FROM shop.collection_event WHERE block_number >= $1")
            .bind(start)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO shop.collection_event (network,block_number,log_index,block_time,
            kind,contract_address,item_id,content_hash,metadata) VALUES ('matic',$1,1,99,'rescue_item','b',NULL,NULL,'replacement')")
            .bind(start).execute(&pool).await.unwrap();
        assert_projection(&pool, 137, start, [2, 0, 0, 2], &[(-2, 1), (0, 1)]).await;
        assert_projection(&pool, 137, start - 1, [1, 0, 0, 1], &[(-2, 1)]).await;
        assert_projection(&pool, 80002, i64::MAX, [0, 0, 0, 0], &[]).await;
        assert_projection(&pool, 137, start, [2, 0, 0, 2], &[(-2, 1), (0, 1)]).await;

        sqlx::query(
            "INSERT INTO shop.collection_event_tx (network,block_number,log_index,tx_hash)
            VALUES ('matic',$1,1,'0x'||repeat('a',64))",
        )
        .bind(start)
        .execute(&pool)
        .await
        .unwrap();
        assert_projection(&pool, 137, start, [1, 1, 0, 2], &[(-2, 1)]).await;
        sqlx::query("TRUNCATE shop.collection_event_tx")
            .execute(&pool)
            .await
            .unwrap();
        assert_projection(&pool, 137, start, [2, 0, 0, 2], &[(-2, 1), (0, 1)]).await;
    }

    #[tokio::test]
    async fn curation_repair_projection_keeps_a_concurrent_dirty_mark() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let start = curations::rescue_start(137);
        let insert = "INSERT INTO shop.collection_event
            (network,block_number,log_index,block_time,kind,contract_address)
            VALUES ('matic',$1,$2,10,'set_approved','a')";
        sqlx::query(insert)
            .bind(start - 1)
            .bind(1)
            .execute(&pool)
            .await
            .unwrap();
        assert_projection(&pool, 137, start, [1, 0, 0, 1], &[(-1, 1)]).await;
        sqlx::query(insert)
            .bind(start - 1)
            .bind(2)
            .execute(&pool)
            .await
            .unwrap();
        let mut publisher = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *publisher)
            .await
            .unwrap();
        let marks: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_repair_dirty")
            .fetch_one(&mut *publisher)
            .await
            .unwrap();
        assert_eq!(marks, 1);
        sqlx::query(insert)
            .bind(start - 1)
            .bind(3)
            .execute(&pool)
            .await
            .unwrap();
        curations::refresh_repair_debt(
            &mut publisher,
            137,
            (Instant::now() + SUMMARY_WITHIN).into_std(),
        )
        .await
        .unwrap();
        // Another touch of the same key commits while the publisher still
        // holds its DELETE locks. Both newer marks survive that publication.
        let mut writer = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout='500ms'")
            .execute(&mut *writer)
            .await
            .unwrap();
        sqlx::query(insert)
            .bind(start - 1)
            .bind(4)
            .execute(&mut *writer)
            .await
            .unwrap();
        writer.commit().await.unwrap();
        publisher.commit().await.unwrap();
        let marks: i64 = sqlx::query_scalar("SELECT count(*) FROM shop.curation_repair_dirty")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(marks, 2);
        assert_projection(
            &pool,
            137,
            start,
            [4, 0, 0, 1],
            &[(-1, 1), (-1, 2), (-1, 3), (-1, 4)],
        )
        .await;
    }

    async fn seed_curation_receipt(pool: &PgPool, block: i64, resolved: bool) {
        sqlx::query(
            "INSERT INTO shop.collection_event
            (network,block_number,log_index,block_time,kind,contract_address)
            VALUES ('matic',$1,1,1,'set_approved','a')",
        )
        .bind(block)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO shop.collection_event_tx
            (network,block_number,log_index,tx_hash,tx_index,resolved,strict)
            VALUES ('matic',$1,1,'0x'||repeat('a',64),1,$2,$2)",
        )
        .bind(block)
        .bind(resolved)
        .execute(pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn curation_repair_projection_allows_batched_writes_while_marks_are_consumed() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, false).await;
        seed_curation_receipt(&pool, block - 1, false).await;
        sqlx::query("UPDATE shop.collection_event SET contract_address='b' WHERE block_number=$1")
            .bind(block)
            .execute(&pool)
            .await
            .unwrap();
        let mut publisher = old_snapshot(&pool).await;
        curations::refresh_repair_debt(
            &mut publisher,
            137,
            (Instant::now() + SUMMARY_WITHIN).into_std(),
        )
        .await
        .unwrap();

        let mut writer = pool.begin().await.unwrap();
        sqlx::query("SET LOCAL lock_timeout='500ms'")
            .execute(&mut *writer)
            .await
            .unwrap();
        // The resolver can retry both receipts without disturbing their debt.
        sqlx::query("UPDATE shop.collection_event_tx SET attempts=attempts+1")
            .execute(&mut *writer)
            .await
            .unwrap();
        let own_marks = "SELECT count(*) FROM shop.curation_repair_dirty_receipt WHERE writer=pg_current_xact_id()";
        assert_eq!(
            sqlx::query_scalar::<_, i64>(own_marks)
                .fetch_one(&mut *writer)
                .await
                .unwrap(),
            0
        );
        // Rewind both positions, including their receipts, then write one
        // collection again while the old marks are still locked.
        sqlx::query("DELETE FROM shop.collection_event")
            .execute(&mut *writer)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO shop.collection_event
            (network,block_number,log_index,block_time,kind,contract_address)
            VALUES ('matic',$1,1,1,'set_approved','a')",
        )
        .bind(block)
        .execute(&mut *writer)
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(own_marks)
                .fetch_one(&mut *writer)
                .await
                .unwrap(),
            2
        );
        writer.commit().await.unwrap();
        publisher.commit().await.unwrap();
        assert_projection(&pool, 137, block, [1, 0, 0, 1], &[(-1, 1)]).await;
    }

    async fn old_snapshot(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("SELECT pg_current_snapshot()")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx
    }

    async fn wait_for_blocker(conn: &mut PgConnection, waiter: i32, holder: i32) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let blocked: bool = sqlx::query_scalar("SELECT $1 = ANY(pg_blocking_pids($2))")
                    .bind(holder)
                    .bind(waiter)
                    .fetch_one(&mut *conn)
                    .await
                    .unwrap();
                if blocked {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn pid(conn: &mut PgConnection) -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(conn)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn curation_repair_projection_refresh_finishes_before_waiting_truncation() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, true).await;
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
        sqlx::query("UPDATE shop.collection_event SET flag=true")
            .execute(&pool)
            .await
            .unwrap();

        // Pause the publisher at its first debt write, after its readiness
        // check. Queue the source truncation there before letting it resume.
        let mut pause = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE shop.curation_repair_debt IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *pause)
            .await
            .unwrap();
        let holder = pid(&mut pause).await;
        let mut publishing = old_snapshot(&pool).await;
        let publisher = pid(&mut publishing).await;
        let published = tokio::spawn(async move {
            curations::refresh_repair_debt(
                &mut publishing,
                137,
                (Instant::now() + SUMMARY_WITHIN).into_std(),
            )
            .await
            .unwrap();
            publishing.commit().await.unwrap();
        });
        wait_for_blocker(&mut pause, publisher, holder).await;
        let mut truncating = pool.begin().await.unwrap();
        let truncator = pid(&mut truncating).await;
        let truncated = tokio::spawn(async move {
            sqlx::query("TRUNCATE shop.collection_event_tx")
                .execute(&mut *truncating)
                .await
                .unwrap();
            truncating.commit().await.unwrap();
        });
        wait_for_blocker(&mut pause, truncator, publisher).await;
        let waiting_on_source: bool = sqlx::query_scalar(
            "SELECT EXISTS (
            SELECT FROM pg_locks WHERE pid=$1 AND NOT granted AND mode='AccessExclusiveLock'
            AND relation='shop.collection_event_tx'::regclass)",
        )
        .bind(truncator)
        .fetch_one(&mut *pause)
        .await
        .unwrap();
        pause.commit().await.unwrap();
        published.await.unwrap();
        truncated.await.unwrap();
        assert!(waiting_on_source);
        assert_projection(&pool, 137, block, [1, 0, 0, 1], &[(-1, 1)]).await;
    }

    #[tokio::test]
    async fn curation_repair_projection_readers_lock_sources_before_coverage() {
        let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, true).await;
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
        let mut reader = pool.acquire().await.unwrap();
        sqlx::query("SET plan_cache_mode=force_generic_plan")
            .execute(&mut *reader)
            .await
            .unwrap();
        let reader_pid = pid(&mut reader).await;
        // Repeat on the same connection to cover prepared plans as well as
        // the first parse. Pin coverage and inspect the locks already held.
        for counts in [true, false, true, false] {
            let mut gate = pool.begin().await.unwrap();
            sqlx::query("LOCK TABLE shop.curation_repair_projection IN ACCESS EXCLUSIVE MODE")
                .execute(&mut *gate)
                .await
                .unwrap();
            let holder = pid(&mut gate).await;
            let read = tokio::spawn(async move {
                if counts {
                    curations::repair_counts(&mut reader, 137, block)
                        .await
                        .unwrap();
                } else {
                    curations::rowless_candidates(&mut reader, 137, block, 10)
                        .await
                        .unwrap();
                }
                reader
            });
            wait_for_blocker(&mut gate, reader_pid, holder).await;
            let sources: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE pid=$1
                AND granted AND mode='AccessShareLock' AND relation IN
                ('shop.collection_event'::regclass,'shop.collection_event_tx'::regclass)",
            )
            .bind(reader_pid)
            .fetch_one(&mut *gate)
            .await
            .unwrap();
            gate.commit().await.unwrap();
            reader = read.await.unwrap();
            assert_eq!(sources, 2, "counts={counts}");
        }
    }

    #[tokio::test]
    async fn curation_repair_projection_truncation_matches_history_across_snapshots() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, true).await;

        // A truncating writer's snapshot predates the first publication.
        let mut truncate = old_snapshot(&pool).await;
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
        sqlx::query("TRUNCATE shop.collection_event_tx")
            .execute(&mut *truncate)
            .await
            .unwrap();
        truncate.commit().await.unwrap();
        assert_projection(&pool, 137, block, [1, 0, 0, 1], &[(-1, 1)]).await;

        // A reader's snapshot predates truncation, but it first opens the
        // source relations after truncation commits.
        sqlx::query(
            "INSERT INTO shop.collection_event_tx
            (network,block_number,log_index,tx_hash,tx_index,resolved,strict)
            VALUES ('matic',$1,1,'0x'||repeat('a',64),1,true,true)",
        )
        .bind(block)
        .execute(&pool)
        .await
        .unwrap();
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
        let mut reader = old_snapshot(&pool).await;
        sqlx::query("TRUNCATE shop.collection_event_tx")
            .execute(&pool)
            .await
            .unwrap();
        let counts = curations::repair_counts(&mut reader, 137, block)
            .await
            .unwrap();
        assert_eq!(
            [
                counts.rowless,
                counts.unresolved,
                counts.unchecked,
                counts.unknown_collections
            ],
            [1, 0, 0, 1]
        );
        let rows = curations::rowless_candidates(&mut reader, 137, block, 10)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].block_number,
                rows[0].log_index,
                rows[0].collection.as_str()
            ),
            (block, 1, "a")
        );
        reader.commit().await.unwrap();
    }

    #[tokio::test]
    async fn curation_repair_projection_allows_receipt_settlement_during_a_rewind() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, false).await;
        assert_projection(&pool, 137, block, [0, 1, 0, 1], &[]).await;

        let mut resolver = pool.begin().await.unwrap();
        let (version, hash, holder): (String, String, i32) = sqlx::query_as(
            "SELECT xmin::text,tx_hash,pg_backend_pid() FROM shop.collection_event_tx
             WHERE network='matic' AND block_number=$1 AND log_index=1 FOR UPDATE SKIP LOCKED",
        )
        .bind(block)
        .fetch_one(&mut *resolver)
        .await
        .unwrap();
        let mut rewind = pool.begin().await.unwrap();
        let waiter: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *rewind)
            .await
            .unwrap();
        let rewound = tokio::spawn(async move {
            sqlx::query(
                "DELETE FROM shop.collection_event WHERE network='matic' AND block_number >= $1",
            )
            .bind(block)
            .execute(&mut *rewind)
            .await
            .unwrap();
            rewind.commit().await.unwrap();
        });
        wait_for_blocker(&mut pool.acquire().await.unwrap(), waiter, holder).await;
        let update = sqlx::query("UPDATE shop.collection_event_tx SET resolved=true,strict=true
            WHERE network='matic' AND block_number=$1 AND log_index=1 AND tx_hash=$2 AND xmin::text=$3")
            .bind(block).bind(hash).bind(version).execute(&mut *resolver).await.unwrap();
        assert_eq!(update.rows_affected(), 1);
        resolver.commit().await.unwrap();
        rewound.await.unwrap();
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
    }

    #[tokio::test]
    async fn curation_repair_projection_resolves_a_receipt_on_its_moved_parent() {
        let Some(pool) = crate::db::scratch::isolated_pool(3).await else {
            return;
        };
        let block = curations::rescue_start(137) - 1;
        seed_curation_receipt(&pool, block, true).await;
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;

        let mut receipt = pool.begin().await.unwrap();
        sqlx::query(
            "DELETE FROM shop.collection_event_tx WHERE network='matic' AND block_number=$1",
        )
        .bind(block)
        .execute(&mut *receipt)
        .await
        .unwrap();
        sqlx::query(
            "UPDATE shop.collection_event SET contract_address='b'
            WHERE network='matic' AND block_number=$1",
        )
        .bind(block)
        .execute(&pool)
        .await
        .unwrap();
        // The event writer and its refresh finish before the receipt writer.
        assert_projection(&pool, 137, block, [0, 0, 0, 0], &[]).await;
        receipt.commit().await.unwrap();
        assert_projection(&pool, 137, block, [1, 0, 0, 1], &[(-1, 1)]).await;
    }

    /// Text the subgraph answers is bounded wherever a diagnostic quotes it:
    /// a deployment of several kilobytes, answered or pinned, gives a line of
    /// a few hundred bytes, in the pin's check and in a negative's height
    /// check alike.
    #[test]
    fn diagnostics_bound_the_subgraphs_text() {
        let tail = "untrusted-tail";
        let long = "x".repeat(8192) + tail;
        let scan = |deployment: &str| Scan {
            id: 1,
            walk: (1, 0),
            deployment: deployment.to_string(),
            block_number: 10,
            block_hash: format!("0x{:064x}", 1),
            last_id: String::new(),
            finished: false,
            negatives_done: false,
        };
        for (answered, pinned) in [(long.as_str(), "known"), ("other", long.as_str())] {
            let scan = scan(pinned);
            let meta = json!({ "hasIndexingErrors": false, "deployment": answered,
                               "block": { "number": 10, "hash": scan.block_hash } });
            for why in [
                check_meta(&meta, &scan).unwrap_err().to_string(),
                meta_hash(&meta, 10, &scan).unwrap_err(),
            ] {
                assert!(
                    why.len() < 400 && !why.contains(tail),
                    "{} bytes",
                    why.len()
                );
            }
        }
    }

    /// A status slot is keyed by the database a pool's connections reach.
    /// With none named, PostgreSQL connects to the user's own: two users of
    /// one endpoint naming none reach two databases, one slot each, and a
    /// user naming none shares the slot of a pool naming that user's
    /// database.
    #[test]
    fn a_status_key_names_the_database_connections_reach() {
        use sqlx::postgres::PgConnectOptions;
        let endpoint = PgConnectOptions::new_without_pgpass()
            .host("db.example")
            .port(5432);
        let alice = endpoint.clone().username("alice");
        let bob = endpoint.clone().username("bob");
        match endpoint.get_database() {
            // The environment names no database (no `PGDATABASE`).
            None => {
                assert_ne!(status_key(&alice), status_key(&bob));
                assert_eq!(status_key(&alice), status_key(&bob.database("alice")));
            }
            // It names one, which both reach.
            Some(_) => assert_eq!(status_key(&alice), status_key(&bob)),
        }
    }
}
