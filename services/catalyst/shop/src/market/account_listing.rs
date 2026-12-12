//! The default Account on-sale page (an owner's on-sale NFTs, newest first)
//! from `shop.account_listing_token` and `shop.account_listing_offer`: rows
//! of source facts that every source commit keeps (schema 35). This reader
//! applies the clocks, cursors and flags on its own snapshot, walks the
//! seller's rows in page order and stops at the page and at the capped total.
use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, NaiveDateTime, Utc};
use sqlx::{PgConnection, PgPool, Row as _};
use std::time::{Duration, Instant};

use super::chain_walk::ChainNet;
use crate::chain_index::catalogue::{MAX_CLOCK_SKEW, READY_WINDOW, published_sql_on};
use crate::land_authz::{LAND_MAINNET, LAND_SEPOLIA};

/// The public total's cap; the reader counts one past it.
const TOTAL_CAP: i64 = 100_000;
/// Token keys per build or pass page (also cut at the schema's collection
/// bound, `account_listing_max_collections`).
const PAGE_KEYS: i32 = 1024;
/// Token keys per prune batch.
const PRUNE_BATCH: i32 = 512;
/// Batches one prune or missing-set sweep runs before it leaves the rest to
/// the next run.
const MAX_BATCHES: usize = 10_000;
/// How often the recompute job looks for dirty networks.
const RECOMPUTE_INTERVAL: Duration = Duration::from_secs(30);
/// The networks, in the order their rows are locked.
const NETWORKS: [&str; 2] = ["ethereum", "matic"];
/// How often the pruner runs, and how far behind now its watermark stays: a
/// page read at a clock older than the watermark reads the exact page.
const PRUNE_INTERVAL: Duration = Duration::from_secs(600);
const PRUNE_MARGIN: chrono::Duration = chrono::Duration::hours(1);
/// How often unreferenced missing entries (left by a catalogue writer at
/// REPEATABLE READ or SERIALIZABLE) are recomputed: while one exists, pages
/// take the wide reader.
const MISSING_INTERVAL: Duration = Duration::from_secs(60);

/// The deployment constants the writer reads, written by a build start. The
/// reader serves only while they equal this binary's.
#[derive(Debug, PartialEq, Eq)]
struct Constants {
    registrar: String,
    land_registry: String,
    estate_registry: String,
    land_backed: Vec<String>,
    eth_chain: i64,
    matic_chain: i64,
    /// `network|chain|address|requires_digest|bit`, in that order.
    venues: Vec<String>,
}

fn constants() -> Constants {
    let (eth_chain, matic_chain) = super::catalog::served_chains();
    let mut venues = Vec::new();
    let mut bit = 1i32;
    for (net, chain) in [
        (ChainNet::Ethereum, eth_chain),
        (ChainNet::Matic, matic_chain),
    ] {
        for &(address, _, requires_digest) in super::trade_events::deployments(chain) {
            venues.push(format!(
                "{}|{chain}|{address}|{requires_digest}|{bit}",
                net.db_name()
            ));
            bit <<= 1;
        }
    }
    Constants {
        registrar: super::nft_index::DCL_REGISTRAR.to_owned(),
        land_registry: LAND_MAINNET.land_registry.to_owned(),
        estate_registry: LAND_MAINNET.estate_registry.to_owned(),
        land_backed: [LAND_MAINNET, LAND_SEPOLIA]
            .iter()
            .flat_map(|n| [n.land_registry.to_owned(), n.estate_registry.to_owned()])
            .collect(),
        eth_chain,
        matic_chain,
        venues,
    }
}

/// The shape of the token rows this binary reads (`rows_version`): 1 adds
/// each row's legacy order price and creation time (`legacy_price`, and
/// `legacy_created_at` in seconds), which the catalogue reads. Any change
/// to what the refresh writes in a token row bumps it: the build job's
/// reshape then rewrites the older rows, and the readers of the new columns
/// read live until it ends ([`catalog_mode`]).
pub(super) const ROWS_VERSION: i32 = 1;

/// The exact reader remains available before the first build, during a
/// rebuild, before an activation and after a rollback.
pub(super) enum Mode {
    /// Serving the build of this epoch.
    Serving(i64),
    Exact(&'static str),
}

/// Whether the rows serve a page read at `instant` on this snapshot.
pub(super) async fn mode(conn: &mut PgConnection, instant: DateTime<Utc>) -> sqlx::Result<Mode> {
    Ok(mode_and_shape(conn, instant).await?.0)
}

/// Whether the rows serve the catalogue's legacy listings, read at `instant`
/// on this snapshot: as [`mode`], and only once the built epoch's rows have
/// this binary's shape ([`ROWS_VERSION`]); until then `rows_version`.
pub(super) async fn catalog_mode(
    conn: &mut PgConnection,
    instant: DateTime<Utc>,
) -> sqlx::Result<Mode> {
    Ok(match mode_and_shape(conn, instant).await? {
        (Mode::Serving(epoch), Some(shape)) if shape >= ROWS_VERSION => Mode::Serving(epoch),
        (Mode::Serving(_), _) => Mode::Exact("rows_version"),
        (exact, _) => exact,
    })
}

/// [`mode`], with the built epoch's `rows_version`, from one statement.
async fn mode_and_shape(
    conn: &mut PgConnection,
    instant: DateTime<Utc>,
) -> sqlx::Result<(Mode, Option<i32>)> {
    let row = sqlx::query(
        "SELECT s.built, s.serving, s.held, s.epoch, s.rows_version, s.registrar, s.land_registry, s.estate_registry,
                s.land_backed, s.eth_chain, s.matic_chain,
                (SELECT coalesce(array_agg(format('%s|%s|%s|%s|%s', v.network, v.chain_id, v.address, v.requires_digest::text, v.bit)
                                 ORDER BY v.bit), '{}') FROM shop.account_listing_venue v) AS venues,
                (SELECT p.before FROM shop.account_listing_pruned p WHERE p.singleton) AS pruned_before,
                (SELECT coalesce(bool_or(n.dirty > n.clean), false) FROM shop.account_listing_network n) AS dirty
         FROM shop.account_listing_state s WHERE s.singleton",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok((Mode::Exact("pre_cutover"), None));
    };
    let shape = row.get::<Option<i32>, _>("rows_version");
    let exact = |reason| Ok((Mode::Exact(reason), shape));
    if !row.get::<bool, _>("built") {
        return exact("pre_cutover");
    }
    if !constants_current(&row) {
        return exact("configuration_cutover");
    }
    if !row.get::<bool, _>("serving") {
        return exact(if row.get::<bool, _>("held") {
            "rollback"
        } else {
            "not_activated"
        });
    }
    // A source transaction past the commit phase's bounds left a network's
    // rows stale until the recompute job's pass ends. The page merges both
    // networks, so either one sends it to the exact reader.
    if row.get::<bool, _>("dirty") {
        return exact("network_recompute");
    }
    // Rows expired by the watermark may be gone: an older page clock reads
    // the exact page. The detail instant is never older than the page clock.
    let pruned: Option<NaiveDateTime> = row.get("pruned_before");
    if pruned.is_some_and(|before| page_clock(instant) < before) {
        return exact("pruned_clock");
    }
    Ok((Mode::Serving(row.get("epoch")), shape))
}

/// Whether the state row's constants (from [`mode`]'s query) are this
/// binary's, and its served chains the mainnet ones (the Account page is
/// mainnet only).
fn constants_current(row: &sqlx::postgres::PgRow) -> bool {
    let stored = Constants {
        registrar: row
            .get::<Option<String>, _>("registrar")
            .unwrap_or_default(),
        land_registry: row
            .get::<Option<String>, _>("land_registry")
            .unwrap_or_default(),
        estate_registry: row
            .get::<Option<String>, _>("estate_registry")
            .unwrap_or_default(),
        land_backed: row
            .get::<Option<Vec<String>>, _>("land_backed")
            .unwrap_or_default(),
        eth_chain: row.get::<Option<i64>, _>("eth_chain").unwrap_or_default(),
        matic_chain: row.get::<Option<i64>, _>("matic_chain").unwrap_or_default(),
        venues: row.get("venues"),
    };
    stored == constants()
        && super::catalog::served_chains()
            == (ChainNet::Ethereum.chain_id(), ChainNet::Matic.chain_id())
}

/// An on-sale page the projection serves that the exact reader answered:
/// counted by reason and page in `catalyst_account_listing_exact_reads_total`
/// (`account`, an owner's page; `listed`, every seller's; `catalog`, a v1
/// catalogue page fetch that read the legacy book: once per fetch, not per
/// request, and a page the cache answers counts nothing), logged at debug
/// only, since every such page takes it while the rows are not served.
pub(super) struct Fallback(pub &'static str, pub &'static str, pub Instant);
impl Drop for Fallback {
    fn drop(&mut self) {
        dcl_metrics::counter!(
            "catalyst_account_listing_exact_reads_total",
            "reason" => self.0,
            "page" => self.1
        )
        .increment(1);
        tracing::debug!(
            reason = self.0,
            page = self.1,
            latency_ms = self.2.elapsed().as_secs_f64() * 1000.0,
            "on-sale page used the exact reader"
        );
    }
}

/// The page's clock: the request instant at millisecond precision, as the
/// exact page binds it.
fn page_clock(instant: DateTime<Utc>) -> NaiveDateTime {
    DateTime::from_timestamp_millis(instant.timestamp_millis())
        .unwrap_or_default()
        .naive_utc()
}

/// One row of the page, in page order.
pub(super) struct Key {
    pub chain_id: i64,
    pub source: String,
    pub contract: String,
    pub token_id: String,
    pub minted_at: i64,
    pub legacy_sold_at: Option<i64>,
}

/// The cursors, flags and index bumps a decision reads, once per statement:
/// `now` the clock (a timestamp parameter), `seller` and `venue` the signers
/// whose index bumps apply (text parameters). With `signers`, also each
/// signer's own bumps per network (`s_<net>_callers`, `s_<net>_bits`, in
/// caller order, from one grouped read per network), for a page over every
/// seller: `seller` NULL then leaves `b_<net>` the contract bumps alone.
fn scalars_sql(now: &str, seller: &str, venue: &str, signers: bool) -> String {
    let (eth, matic) = super::catalog::served_chains();
    let published = published_sql_on("c", now, eth, matic);
    let trade_cursors = super::trade_events::trade_cursors_sql(now);
    let bumps = |net: &str, cursor: &str, signer: &str| {
        format!(
            "CASE WHEN {cursor}.caught_up THEN 0::smallint ELSE (
               SELECT coalesce(bit_or(v.bit), 0)::smallint FROM shop.account_listing_venue v
               WHERE v.network = '{net}' AND EXISTS (
                   SELECT FROM shop.trade_event e
                   WHERE e.network = '{net}' AND e.marketplace_address = v.address
                     AND e.block_number > {cursor}.folded_block AND e.new_index IS NOT NULL
                     AND (e.kind = 'contract_index_increased'
                          OR (e.kind = 'signer_index_increased' AND e.caller = {signer})))) END"
        )
    };
    // Each signer's bumps since the cursor, none once it is caught up: two
    // arrays in caller order, from one grouped read of the network, that a
    // row reads by its seller's position (parallel safe, unlike a per-row
    // subquery).
    let signer_bumps = |net: &str, cursor: &str, alias: &str| {
        format!(
            " LEFT JOIN LATERAL (
               SELECT coalesce(array_agg(s.caller ORDER BY s.caller), '{{}}') AS callers,
                      coalesce(array_agg(s.bits ORDER BY s.caller), '{{}}') AS bits FROM (
                 SELECT shop.account_listing_address(e.caller) AS caller, bit_or(v.bit)::smallint AS bits
                 FROM shop.account_listing_venue v
                 JOIN shop.trade_event e ON e.network = v.network AND e.marketplace_address = v.address
                 WHERE v.network = '{net}' AND NOT coalesce({cursor}.caught_up, false)
                   AND e.block_number > {cursor}.folded_block
                   AND e.new_index IS NOT NULL AND e.kind = 'signer_index_increased'
                 GROUP BY 1) s) {alias} ON true"
        )
    };
    let (signers, signer_joins) = if signers {
        (
            ", se.callers AS s_eth_callers, se.bits AS s_eth_bits, \
             sm.callers AS s_matic_callers, sm.bits AS s_matic_bits"
                .to_owned(),
            format!(
                "{}{}",
                signer_bumps("ethereum", "te", "se"),
                signer_bumps("matic", "tm", "sm")
            ),
        )
    } else {
        (String::new(), String::new())
    };
    format!(
        "SELECT ne.folded_block AS nft_eth, nm.folded_block AS nft_matic,
                te.folded_block AS t_eth, tm.folded_block AS t_matic,
                coalesce(te.caught_up, false) AS c_eth, coalesce(tm.caught_up, false) AS c_matic,
                lf.folded_block AS land_fold,
                {b_eth} AS b_eth, {b_matic} AS b_matic, {b_eth_venue} AS b_eth_venue,
                {flagged} AS flagged,
                (SELECT coalesce(array_agg(m.item_key), '{{}}') FROM shop.account_listing_missing m) AS missing{signers}
         FROM (SELECT 1) one
         LEFT JOIN LATERAL (SELECT c.folded_block FROM shop.chain_cursor c
                            WHERE c.indexer = 'nft' AND c.network = 'ethereum' AND {published}) ne ON true
         LEFT JOIN LATERAL (SELECT c.folded_block FROM shop.chain_cursor c
                            WHERE c.indexer = 'nft' AND c.network = 'matic' AND {published}) nm ON true
         LEFT JOIN LATERAL (SELECT c.folded_block, c.caught_up FROM ({trade_cursors}) c
                            WHERE c.network = 'ethereum' AND c.chain_id = {eth}) te ON true
         LEFT JOIN LATERAL (SELECT c.folded_block, c.caught_up FROM ({trade_cursors}) c
                            WHERE c.network = 'matic' AND c.chain_id = {matic}) tm ON true
         LEFT JOIN LATERAL (SELECT c.folded_block FROM land_authz.index_cursor c
                            WHERE c.network = '{land_network}' AND c.land_registry = '{land}'
                              AND c.estate_registry = '{estate}' AND c.full_replay_started
                              AND c.folded_block IS NOT NULL
                              AND c.folded_at BETWEEN {now} - interval '{window} seconds'
                                                  AND {now} + interval '{skew} seconds') lf ON true{signer_joins}",
        b_eth = bumps("ethereum", "te", seller),
        b_matic = bumps("matic", "tm", seller),
        b_eth_venue = bumps("ethereum", "te", venue),
        flagged = flagged_contracts_sql(),
        land_network = LAND_MAINNET.network,
        land = LAND_MAINNET.land_registry,
        estate = LAND_MAINNET.estate_registry,
        window = READY_WINDOW.num_seconds(),
        skew = MAX_CLOCK_SKEW.num_seconds(),
    )
}

/// The contracts whose NFT rows owe a refold or wait on a backfill, as
/// `network:contract` text: one read per statement (`refold_owed OR backfill
/// pending`, one partial index per arm). The account pages and the
/// catalogue's legacy listings from these rows refuse those contracts' rows
/// alike.
pub(super) fn flagged_contracts_sql() -> String {
    format!(
        "(SELECT coalesce(array_agg(w.network || ':' || w.contract_address), '{{}}') FROM (
           SELECT f.network, f.contract_address FROM shop.nft_contract f
           WHERE f.network IN ('ethereum', 'matic') AND f.backfill_from_block IS NOT NULL
             AND (f.refold_owed OR ({backfill}))
           UNION ALL
           SELECT f.network, f.contract_address FROM shop.nft_contract f
           WHERE f.network IN ('ethereum', 'matic') AND f.refold_owed AND f.backfill_from_block IS NULL) w)",
        backfill = super::nft_index::BACKFILL_PENDING_SQL,
    )
}

fn address_key(address: &str) -> String {
    format!("decode('{}', 'hex')", address.trim_start_matches("0x"))
}

/// `eth` or `matic` of the scalars `sc`, by token row `q`'s chain.
fn by_chain(eth: &str, matic: &str) -> String {
    format!("CASE q.chain_id WHEN 1 THEN sc.{eth} ELSE sc.{matic} END")
}

/// The v3 backing proof of token row `q` (the sent asset's: its LAND right on
/// a LAND or Estate registry, else its NFT row) against the scalars `sc`;
/// `wide` also refuses a flagged contract (heap columns of `q`).
fn backing_sql(wide: bool) -> String {
    let land_backed = [LAND_MAINNET, LAND_SEPOLIA]
        .iter()
        .flat_map(|n| [address_key(n.land_registry), address_key(n.estate_registry)])
        .collect::<Vec<_>>()
        .join(", ");
    let land_served = format!(
        "{}, {}",
        address_key(LAND_MAINNET.land_registry),
        address_key(LAND_MAINNET.estate_registry)
    );
    let nft_fold = by_chain("nft_eth", "nft_matic");
    let flagged = if wide {
        " AND NOT ((q.network || ':' || q.contract) = ANY (sc.flagged))"
    } else {
        ""
    };
    format!(
        "(q.backing_owner_match AND {t_fold} IS NOT NULL
          AND CASE WHEN q.chain_id = 1 AND q.contract_key IN ({land_backed})
                   THEN q.contract_key IN ({land_served}) AND sc.land_fold IS NOT NULL
                        AND q.transferred_block <= sc.land_fold AND coalesce(q.max_transfer_block, -1) <= sc.land_fold
                   ELSE {nft_fold} IS NOT NULL AND q.transferred_block <= {nft_fold}
                        AND coalesce(q.max_transfer_block, -1) <= {nft_fold}{flagged} END)",
        t_fold = by_chain("t_eth", "t_matic"),
    )
}

/// Whether offer `o` of token row `q` passes the dynamic trade clauses at
/// `now` and `since`, with `bumped` the venue bits whose index moved.
fn offer_live_sql(now: &str, since: &str, bumped: &str) -> String {
    let t_fold = by_chain("t_eth", "t_matic");
    let caught = by_chain("c_eth", "c_matic");
    format!(
        "o.expires_at > {now} AND o.effective_since <= {now} AND o.verdict_block <= {t_fold}
         AND ({caught} OR (coalesce(o.excl_block, -1) <= {t_fold} AND (o.venue_bit & {bumped}) = 0))
         AND ({since}::timestamp IS NULL OR o.mirrored_from IS NULL OR o.mirrored_at >= {since}::timestamp)"
    )
}

/// The pieces of token row `q`'s decision (`bumped`: the venue bits whose
/// index moved for its signer): the legacy alternative; the v3 one's base (an unexpired offer and
/// the backing proof), its bounds witness, and the exact probe of the offers
/// through the packed probe index.
struct Decision {
    legacy: String,
    v3_base: String,
    witness: String,
    probe: String,
}

fn decision(now_ms: &str, now: &str, since: &str, wide: bool, bumped: &str) -> Decision {
    let t_fold = by_chain("t_eth", "t_matic");
    let caught = by_chain("c_eth", "c_matic");
    Decision {
        legacy: format!("coalesce(q.legacy_expires_ms > {now_ms}, false)"),
        v3_base: format!("(q.v3_max_expires > {now} AND {})", backing_sql(wide)),
        witness: format!(
            "coalesce(q.v3_max_effective <= {now} AND q.v3_max_verdict <= {t_fold}
                      AND ({caught} OR (coalesce(q.v3_max_excl, -1) <= {t_fold} AND (q.v3_venue_mask & {bumped}) = 0))
                      AND ({since}::timestamp IS NULL OR NOT q.v3_any_mirrored), false)"
        ),
        probe: format!(
            "EXISTS (SELECT FROM shop.account_listing_offer o
                     WHERE (o.seller, o.chain_id, o.contract_key, o.token_id) = (q.seller, q.chain_id, q.contract_key, q.token_id)
                       AND {})",
            offer_live_sql(now, since, bumped).replace("o.mirrored_from IS NULL", "NOT o.mirrored")
        ),
    }
}

impl Decision {
    fn sql(&self) -> String {
        format!(
            "({} OR ({} AND ({} OR {})))",
            self.legacy, self.v3_base, self.witness, self.probe
        )
    }
}

/// The scalars a page statement binds after its seven parameters, in order,
/// with their types: read by [`scalars_sql`] on the same snapshot first, so
/// the statement holds no CTE scan and its total can run in parallel.
const PAGE_SCALARS: [(&str, &str); 12] = [
    ("nft_eth", "bigint"),
    ("nft_matic", "bigint"),
    ("t_eth", "bigint"),
    ("t_matic", "bigint"),
    ("c_eth", "boolean"),
    ("c_matic", "boolean"),
    ("land_fold", "bigint"),
    ("b_eth", "smallint"),
    ("b_matic", "smallint"),
    ("b_eth_venue", "smallint"),
    ("flagged", "text[]"),
    ("missing", "text[]"),
];

/// The scalars the every-seller page binds after its six parameters: the
/// contract bumps (`b_<net>`, read with no seller) and each signer's own.
const LISTED_SCALARS: [(&str, &str); 15] = [
    ("nft_eth", "bigint"),
    ("nft_matic", "bigint"),
    ("t_eth", "bigint"),
    ("t_matic", "bigint"),
    ("c_eth", "boolean"),
    ("c_matic", "boolean"),
    ("land_fold", "bigint"),
    ("b_eth", "smallint"),
    ("b_matic", "smallint"),
    ("flagged", "text[]"),
    ("missing", "text[]"),
    ("s_eth_callers", "bytea[]"),
    ("s_eth_bits", "smallint[]"),
    ("s_matic_callers", "bytea[]"),
    ("s_matic_bits", "smallint[]"),
];

/// `sql` with each `sc.<scalar>` of `scalars` as its bound parameter, from
/// `$first` on.
fn bind_scalars(sql: &str, scalars: &[(&str, &str)], first: usize) -> String {
    let mut out = sql.to_owned();
    // Longest names first: `b_eth_venue` before `b_eth`.
    let mut order: Vec<(usize, &(&str, &str))> = scalars.iter().enumerate().collect();
    order.sort_by_key(|(_, (name, _))| std::cmp::Reverse(name.len()));
    for (i, (name, ty)) in order {
        out = out.replace(&format!("sc.{name}"), &format!("${}::{ty}", i + first));
    }
    debug_assert!(!out.contains("sc."), "{out}");
    // [`bind_scalar_values`] binds every scalar, after the caller's
    // `first - 1` parameters. The narrow statements leave `flagged` and
    // `missing` unused, which Postgres accepts: every parameter is sent
    // with its type.
    debug_assert!(
        highest_placeholder(&out) < first + scalars.len(),
        "a parameter past the scalars: {out}"
    );
    out
}

/// The highest `$n` of `sql`.
fn highest_placeholder(sql: &str) -> usize {
    sql.split('$')
        .skip(1)
        .filter_map(|tail| {
            let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
            tail[..digits].parse().ok()
        })
        .max()
        .unwrap_or(0)
}

type PgQuery<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

/// `q` with each of `scalars` bound from the scalars row `sc`, in their order
/// and by their type: the parameters [`bind_scalars`] numbers.
fn bind_scalar_values<'q>(
    mut q: PgQuery<'q>,
    sc: &sqlx::postgres::PgRow,
    scalars: &[(&str, &str)],
) -> PgQuery<'q> {
    for &(name, ty) in scalars {
        q = match ty {
            "bigint" => q.bind(sc.get::<Option<i64>, _>(name)),
            "boolean" => q.bind(sc.get::<bool, _>(name)),
            "smallint" => q.bind(sc.get::<i16, _>(name)),
            "text[]" => q.bind(sc.get::<Vec<String>, _>(name)),
            "bytea[]" => q.bind(sc.get::<Vec<Vec<u8>>, _>(name)),
            "smallint[]" => q.bind(sc.get::<Vec<i16>, _>(name)),
            _ => unreachable!("scalar type {ty}"),
        };
    }
    q
}

/// The page and capped total statement. Parameters: $1 seller, $2 page clock
/// (ms), $3 page clock, $4 mirrored-since, $5 rentals venue, $6 admitted
/// custody keys (`contract-token`), $7 admitted kind codes, then
/// [`PAGE_SCALARS`]. `wide` applies the flagged contracts and the missing
/// catalogue keys per row; the narrow statement reads the page indexes alone.
///
/// The page walks each input in page order and stops at 24. The total walks
/// the direct rows' parallel-safe part (legacy, backing, bounds) in a
/// subquery a parallel index-only scan can serve, and applies the
/// correlated offer probe above it: that probe is parallel-restricted.
fn page_sql(wide: bool) -> String {
    let direct = decision("$2", "$3", "$4", wide, &by_chain("b_eth", "b_matic"));
    let custody = decision("$2", "$3", "$4", wide, "sc.b_eth_venue");
    let missing = if wide {
        " AND NOT (q.kind_code = 0 AND q.item_key = ANY (sc.missing))"
    } else {
        ""
    };
    let seller = "shop.account_listing_address($1)";
    let venue = "CASE WHEN cardinality($6::text[]) > 0
                      AND shop.account_listing_address($1) <> shop.account_listing_address($5)
                 THEN shop.account_listing_address($5) END";
    let rows = format!(
        "q.seller = {seller} AND q.owner_match AND q.kind_code = ANY ($7::smallint[]){missing}"
    );
    bind_scalars(
        &format!(
        "WITH direct AS NOT MATERIALIZED (
           SELECT q.chain_id, q.contract_key, q.token_id, q.kind_code, q.minted
           FROM shop.account_listing_token q WHERE {rows} AND {direct_sql}),
         custody AS NOT MATERIALIZED (
           SELECT q.chain_id, q.contract_key, q.token_id, q.kind_code, q.minted
           FROM unnest($6::text[]) ck
           -- One primary-key probe per admitted key (OFFSET 0 keeps it per key).
           CROSS JOIN LATERAL (SELECT r.* FROM shop.account_listing_token r
               WHERE (r.seller, r.network, r.contract, r.token_id, r.kind)
                   = ({venue}, 'ethereum', split_part(ck, '-', 1), split_part(ck, '-', 2)::numeric, 'land')
               OFFSET 0) q
           WHERE q.owner_match AND 1 = ANY ($7::smallint[]) AND {custody_sql}),
         page AS (
           SELECT m.* FROM (
             (SELECT * FROM direct d ORDER BY d.minted DESC NULLS LAST, d.contract_key, d.token_id, d.chain_id, d.kind_code LIMIT 24)
             UNION ALL
             (SELECT * FROM custody c ORDER BY c.minted DESC NULLS LAST, c.contract_key, c.token_id, c.chain_id, c.kind_code LIMIT 24)) m
           ORDER BY m.minted DESC NULLS LAST, m.contract_key, m.token_id, m.chain_id, m.kind_code LIMIT 24),
         total AS (
           SELECT count(*) AS n FROM (SELECT 1 FROM (
             SELECT 1 FROM (
               SELECT q.seller, q.chain_id, q.contract_key, q.token_id, {legacy} AS legacy_ok, {v3_base} AS v3_base,
                      {witness} AS witness
               FROM shop.account_listing_token q WHERE {rows} AND ({legacy} OR {v3_base}) OFFSET 0) q
             WHERE q.legacy_ok OR (q.v3_base AND (q.witness OR {probe}))
             UNION ALL SELECT 1 FROM custody) u LIMIT {limit}) x)
         SELECT total.n AS total, p.chain_id::bigint AS chain_id,
                shop.account_listing_address_text(p.contract_key) AS contract, p.token_id::text AS token_id,
                CASE p.kind_code WHEN 0 THEN 'collection' WHEN 1 THEN 'land' ELSE 'name' END AS kind, p.minted,
                CASE WHEN p.kind_code = 1 THEN (
                    SELECT max(s.block_time) FROM shop.nft_event s
                    WHERE s.network = 'ethereum' AND s.contract_address = shop.account_listing_address_text(p.contract_key)
                      AND s.token_id = p.token_id AND s.kind = 'order_successful') END AS legacy_sold_at
         FROM total LEFT JOIN page p ON true
         ORDER BY p.minted DESC NULLS LAST, p.contract_key, p.token_id, p.chain_id, p.kind_code",
        direct_sql = direct.sql(),
        custody_sql = custody.sql(),
        legacy = direct.legacy,
        v3_base = direct.v3_base,
        witness = direct.witness,
        probe = direct.probe,
        limit = TOTAL_CAP + 1,
        ),
        &PAGE_SCALARS,
        8,
    )
}

/// The on-sale page of every seller and its total capped at `cap`.
/// Parameters: $1 page clock (ms), $2 page clock, $3 mirrored-since, $4
/// admitted kind codes, $5 `first`, $6 `skip`, then [`LISTED_SCALARS`].
/// Each row is decided as on the Account page, its index bumps those of the
/// contracts and of its own seller. There is no custody merge: LAND the
/// rentals venue holds is not attributed to its lessor here.
///
/// No index orders every seller's rows, so the statement reads the table
/// once: `listed` keeps the rows on sale, and the page (a top-N) and the
/// total read that. The scan is the table's sequential one, which reads
/// ahead, where a full scan of an index reads its pages one at a time:
/// - it selects `kind`, which no covering index holds;
/// - it filters on the row's own columns only, below `OFFSET 0`, and the
///   offer probe applies above it. Costed inside the scan, the probe made a
///   bitmap scan of the whole page index look cheaper. The joined shape's
///   signers join above it too: joined below it, on the plan test's rows, a
///   custom plan at 10,000 signers merged on the seller, reading the table
///   by its seller index at `random_page_cost` 1.1.
///
/// `every_sellers_page_reads_the_table_by_one_sequential_scan` asserts the
/// plan and catches the first reason (a covering index, `kind_code` for
/// `kind`). Its rows don't make the planner cost the probe into an index
/// scan, so the `OFFSET 0` fence rests on the dev measurement in METRICS.md,
/// "On-sale page of every seller".
///
/// A row's own signer bumps ([`ListedShape`]): `joined` false looks its
/// seller up in each network's callers (`array_position`, rows times
/// signers); `joined` true left-joins the fenced rows to
/// `unnest(callers, bits)` per network instead, a hash join (or, in a
/// custom plan with many signers, a merge join) that reads each list once,
/// and the same `CASE` on `chain_id` reads the joined bits of the row's
/// network, for the witness and the probe, both above the fence. A row
/// joins at most one element of each list: a network's callers are strictly
/// increasing ([`listed_statement`] checks).
/// `every_sellers_joined_page_hashes_each_networks_signers` asserts that no
/// list is joined by a nested loop, under both plan cache modes.
fn listed_page_sql(wide: bool, cap: i64, joined: bool) -> String {
    let bumped = |net: &str| {
        if joined {
            format!("sc.b_{net} | coalesce(j{net}.bits, 0::smallint)")
        } else {
            format!(
                "sc.b_{net} | coalesce((sc.s_{net}_bits)[array_position(sc.s_{net}_callers, q.seller)], 0::smallint)"
            )
        }
    };
    let bumped = format!(
        "(CASE q.chain_id WHEN 1 THEN {} ELSE {} END)",
        bumped("eth"),
        bumped("matic")
    );
    let direct = decision("$1", "$2", "$3", wide, &bumped);
    // Below the fence, the lookup decides the witness on the row; the joined
    // shape passes up what the witness reads and decides it above, on the
    // joined bits. Each list joins every row, at most one element each (its
    // callers are unique), and the CASE above reads the row's own network's,
    // as the lookup does: a network condition in the joins would change
    // nothing.
    let (below, above, joins) = if joined {
        (
            "q.v3_max_effective, q.v3_max_verdict, q.v3_max_excl, q.v3_venue_mask, q.v3_any_mirrored".to_owned(),
            direct.witness.clone(),
            "
                 LEFT JOIN unnest(sc.s_eth_callers, sc.s_eth_bits) AS jeth(caller, bits) ON jeth.caller = q.seller
                 LEFT JOIN unnest(sc.s_matic_callers, sc.s_matic_bits) AS jmatic(caller, bits)
                   ON jmatic.caller = q.seller",
        )
    } else {
        (
            format!("{} AS witness", direct.witness),
            "q.witness".to_owned(),
            "",
        )
    };
    let missing = if wide {
        " AND NOT (q.kind_code = 0 AND q.item_key = ANY (sc.missing))"
    } else {
        ""
    };
    let rows = format!("q.owner_match AND q.kind_code = ANY ($4::smallint[]){missing}");
    // `q.kind` is selected for the plan, not only for the output: no index
    // covers it, which keeps a full index-only scan of a page index out (see
    // above). Do not swap it for `kind_code`, or cover it in an index.
    bind_scalars(
        &format!(
            "WITH listed AS MATERIALIZED (
               SELECT q.chain_id, q.contract_key, q.token_id, q.kind_code, q.kind, q.minted FROM (
                 SELECT q.seller, q.chain_id, q.contract_key, q.token_id, q.kind_code, q.kind, q.minted,
                        {legacy} AS legacy_ok, {v3_base} AS v3_base, {below}
                 FROM shop.account_listing_token q WHERE {rows} AND ({legacy} OR {v3_base}) OFFSET 0) q{joins}
               WHERE q.legacy_ok OR (q.v3_base AND ({above} OR {probe}))),
             page AS (
               SELECT * FROM listed q
               ORDER BY q.minted DESC NULLS LAST, q.contract_key, q.token_id, q.chain_id, q.kind_code
               LIMIT $5 OFFSET $6),
             total AS (SELECT count(*) AS n FROM (SELECT 1 FROM listed LIMIT {limit}) x)
             SELECT total.n AS total, p.chain_id::bigint AS chain_id,
                    shop.account_listing_address_text(p.contract_key) AS contract, p.token_id::text AS token_id,
                    p.kind::text AS kind, p.minted,
                    CASE WHEN p.kind_code = 1 THEN (
                        SELECT max(s.block_time) FROM shop.nft_event s
                        WHERE s.network = 'ethereum' AND s.contract_address = shop.account_listing_address_text(p.contract_key)
                          AND s.token_id = p.token_id AND s.kind = 'order_successful') END AS legacy_sold_at
             FROM total LEFT JOIN page p ON true
             ORDER BY p.minted DESC NULLS LAST, p.contract_key, p.token_id, p.chain_id, p.kind_code",
            legacy = direct.legacy,
            v3_base = direct.v3_base,
            probe = direct.probe,
            limit = cap + 1,
        ),
        &LISTED_SCALARS,
        7,
    )
}

/// The first 24 keys of `seller`'s on-sale page at `instant` and its total,
/// capped at 100,000: `sources` the admitted page sources, `custody` the
/// admitted LAND custody keys (`contract-token`) of the rentals venue. Two
/// statements on the caller's snapshot: the scalars, then the page.
pub(super) async fn page_keys(
    conn: &mut PgConnection,
    seller: &str,
    sources: super::nft_reads::Sources,
    custody: &[String],
    instant: DateTime<Utc>,
    since: Option<NaiveDateTime>,
) -> sqlx::Result<(Vec<Key>, i64)> {
    let kinds = kind_codes(sources);
    let now = page_clock(instant);
    let rentals = crate::rentals::index::RENTALS_MAINNET;
    let sc = sqlx::query(sqlx::AssertSqlSafe(scalars_sql("$1", "$2", "$3", false)))
        .bind(now)
        .bind(seller)
        .bind(rentals)
        .fetch_one(&mut *conn)
        .await?;
    let flagged: Vec<String> = sc.get("flagged");
    let missing: Vec<String> = sc.get("missing");
    let wide = !flagged.is_empty() || !missing.is_empty();
    // The planner costs no cold I/O, so a large seller's total walk would
    // stay serial: free parallel setup and tuples for this statement only.
    // A small seller's index range stays under min_parallel_index_scan_size
    // and serial. The caller's values come back after it (transaction-local).
    let (setup, tuple): (String, String) = sqlx::query_as(
        "SELECT current_setting('parallel_setup_cost'), current_setting('parallel_tuple_cost')",
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query("SELECT set_config('parallel_setup_cost', '0', true), set_config('parallel_tuple_cost', '0', true)")
        .execute(&mut *conn)
        .await?;
    let page = sqlx::query(sqlx::AssertSqlSafe(page_sql(wide)))
        .bind(seller)
        .bind(instant.timestamp_millis())
        .bind(now)
        .bind(since)
        .bind(rentals)
        .bind(custody)
        .bind(&kinds);
    let rows = bind_scalar_values(page, &sc, &PAGE_SCALARS)
        .fetch_all(&mut *conn)
        .await?;
    // (On an error the transaction is over, and its local settings with it.)
    sqlx::query("SELECT set_config('parallel_setup_cost', $1, true), set_config('parallel_tuple_cost', $2, true)")
        .bind(setup)
        .bind(tuple)
        .execute(&mut *conn)
        .await?;
    Ok(page_of(&rows, TOTAL_CAP))
}

/// The kind codes of the admitted page sources.
fn kind_codes(sources: super::nft_reads::Sources) -> Vec<i16> {
    let mut kinds: Vec<i16> = Vec::new();
    if sources.collections {
        kinds.push(0);
    }
    if sources.land {
        kinds.push(1);
    }
    if sources.names {
        kinds.push(2);
    }
    kinds
}

/// A page statement's keys, in page order, and its total capped at `cap`.
fn page_of(rows: &[sqlx::postgres::PgRow], cap: i64) -> (Vec<Key>, i64) {
    let total = rows
        .first()
        .map_or(0, |r| r.get::<i64, _>("total"))
        .min(cap);
    let keys = rows
        .iter()
        .filter(|r| r.get::<Option<String>, _>("contract").is_some())
        .map(|r| Key {
            chain_id: r.get("chain_id"),
            source: r.get("kind"),
            contract: r.get("contract"),
            token_id: r.get("token_id"),
            minted_at: r.get::<Option<i64>, _>("minted").unwrap_or_default(),
            legacy_sold_at: r.get("legacy_sold_at"),
        })
        .collect();
    (keys, total)
}

/// The most signers with an index bump past their network's trade cursor
/// that the every-seller page looks up row by row ([`ListedShape::Lookup`]):
/// rows times signers, about 2.7 ms a signer on 75,000 rows. Up to here the
/// common case, none, keeps that statement and its plan. The dev database's
/// trade history holds no signer bump on either network.
pub(super) const LISTED_SIGNER_LOOKUP: usize = 16;

/// The most such signers the every-seller page joins ([`ListedShape::Joined`]):
/// 155 to 296 ms of execution measured on the dev database from 17 to 10,000
/// per network, custom or generic plan. Past it, the page is the exact
/// reader's: the joined shape is unmeasured beyond.
pub(super) const LISTED_SIGNER_CAP: usize = 10_000;

/// How the every-seller page reads each row's own signer bumps, from the
/// larger network's count of bumped signers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListedShape {
    /// Up to [`LISTED_SIGNER_LOOKUP`]: each row looks its seller up.
    Lookup,
    /// Up to [`LISTED_SIGNER_CAP`]: the rows are joined to the signers.
    Joined,
    /// Past it: no page statement; the exact reader answers.
    Exact,
}

/// The shape for `eth` and `matic` bumped signers: the larger decides, so
/// one network past the lookup's limit joins both.
pub(super) fn listed_shape(eth: usize, matic: usize) -> ListedShape {
    match eth.max(matic) {
        n if n <= LISTED_SIGNER_LOOKUP => ListedShape::Lookup,
        n if n <= LISTED_SIGNER_CAP => ListedShape::Joined,
        _ => ListedShape::Exact,
    }
}

/// Whether `callers` is strictly increasing in `bytea` order (Rust's byte
/// slice order: the common prefix bytewise, then the shorter first), which
/// the joined shape needs: no element twice, so no row joined twice. The
/// scalars group each network's bumps by caller and sort them, so it holds
/// unless that statement changes.
pub(super) fn strictly_increasing(callers: &[Vec<u8>]) -> bool {
    callers.windows(2).all(|w| w[0] < w[1])
}

/// The every-seller page statement for these lists of bumped signers:
/// `Some(joined)` ([`listed_page_sql`]), or `None` for the exact reader,
/// past [`LISTED_SIGNER_CAP`] or when a list the join would read isn't
/// [`strictly_increasing`] (logged once per process: the scalars changed;
/// the `signers` reason counts every request).
pub(super) fn listed_statement(eth: &[Vec<u8>], matic: &[Vec<u8>]) -> Option<bool> {
    static UNORDERED_LOGGED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    match listed_shape(eth.len(), matic.len()) {
        ListedShape::Lookup => Some(false),
        ListedShape::Joined if strictly_increasing(eth) && strictly_increasing(matic) => Some(true),
        ListedShape::Joined => {
            if !UNORDERED_LOGGED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    eth = eth.len(),
                    matic = matic.len(),
                    "account listing: a network's bumped signers aren't strictly increasing; every seller's page is the exact reader's"
                );
            }
            None
        }
        ListedShape::Exact => None,
    }
}

/// The window `first`/`skip` of every seller's on-sale page at `instant`,
/// and its total capped at `cap` (the route's is 100,000): the keys
/// [`page_keys`] gives for one seller, over all of them. Two statements on
/// the caller's snapshot: the scalars, then the page. `None`, with no page
/// statement, where [`listed_statement`] says so.
pub(super) async fn listed_page_keys(
    conn: &mut PgConnection,
    sources: super::nft_reads::Sources,
    (first, skip): (i64, i64),
    instant: DateTime<Utc>,
    since: Option<NaiveDateTime>,
    cap: i64,
) -> sqlx::Result<Option<(Vec<Key>, i64)>> {
    listed_page_keys_in(conn, sources, (first, skip), instant, since, cap, None).await
}

/// [`listed_page_keys`] with the page statement's shape given, whatever the
/// signers' count: the parity tests compare both shapes on one snapshot.
#[cfg(test)]
pub(super) async fn listed_page_keys_shaped(
    conn: &mut PgConnection,
    sources: super::nft_reads::Sources,
    window: (i64, i64),
    instant: DateTime<Utc>,
    since: Option<NaiveDateTime>,
    joined: bool,
) -> sqlx::Result<(Vec<Key>, i64)> {
    let page = listed_page_keys_in(
        conn,
        sources,
        window,
        instant,
        since,
        TOTAL_CAP,
        Some(joined),
    );
    Ok(page.await?.expect("a shape given has a page"))
}

async fn listed_page_keys_in(
    conn: &mut PgConnection,
    sources: super::nft_reads::Sources,
    (first, skip): (i64, i64),
    instant: DateTime<Utc>,
    since: Option<NaiveDateTime>,
    cap: i64,
    shaped: Option<bool>,
) -> sqlx::Result<Option<(Vec<Key>, i64)>> {
    let now = page_clock(instant);
    let sc = sqlx::query(sqlx::AssertSqlSafe(scalars_sql(
        "$1",
        "NULL::text",
        "NULL::text",
        true,
    )))
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    let [eth, matic] =
        ["s_eth_callers", "s_matic_callers"].map(|name| sc.get::<Vec<Vec<u8>>, _>(name));
    let Some(joined) = shaped.or_else(|| listed_statement(&eth, &matic)) else {
        return Ok(None);
    };
    let flagged: Vec<String> = sc.get("flagged");
    let missing: Vec<String> = sc.get("missing");
    let wide = !flagged.is_empty() || !missing.is_empty();
    let page = sqlx::query(sqlx::AssertSqlSafe(listed_page_sql(wide, cap, joined)))
        .bind(instant.timestamp_millis())
        .bind(now)
        .bind(since)
        .bind(kind_codes(sources))
        .bind(first)
        .bind(skip);
    let rows = bind_scalar_values(page, &sc, &LISTED_SCALARS)
        .fetch_all(&mut *conn)
        .await?;
    Ok(Some(page_of(&rows, cap)))
}

/// The newest open v3 listing of each `(network, contract, token, owner)`,
/// signed by that owner, at the detail `instant` and `since`: the order a row
/// without a legacy one carries, as `orders::open_trade_orders_on` answers.
pub(super) async fn trade_orders(
    conn: &mut PgConnection,
    instant: NaiveDateTime,
    since: Option<NaiveDateTime>,
    wanted: &[(String, String, String, String)],
) -> sqlx::Result<std::collections::HashMap<(String, String, String), super::orders::Order>> {
    if wanted.is_empty() {
        return Ok(Default::default());
    }
    let (mut nets, mut addrs, mut tokens, mut owners) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (net, addr, tok, owner) in wanted {
        nets.push(net.as_str());
        addrs.push(addr.as_str());
        tokens.push(tok.as_str());
        owners.push(owner.as_str());
    }
    let scalars = scalars_sql("$1", "NULL::text", "NULL::text", false);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "WITH sc AS MATERIALIZED ({scalars}),
         wanted AS (SELECT DISTINCT * FROM unnest($3::text[], $4::text[], $5::text[], $6::text[]) k(net, addr, tok, owner)
                    WHERE k.tok ~ '^(0|[1-9][0-9]{{0,77}})$')
         SELECT k.net, k.addr, k.tok, w.trade_id::text AS id, w.marketplace AS marketplace_address, w.contract AS nft_address,
                w.token_id::text AS token_id, w.amount::text AS price, shop.account_listing_address_text(w.seller) AS owner,
                w.beneficiary AS payee, (extract(epoch FROM w.created_at) * 1000)::bigint AS created_at,
                (extract(epoch FROM w.expires_at) * 1000)::bigint AS expires_at, upper(w.network) AS network,
                w.chain_id::bigint AS chain_id, mod(w.token_id, {shift}::numeric)::text AS issued_id
         FROM wanted k CROSS JOIN sc
         CROSS JOIN LATERAL (SELECT t.* FROM shop.account_listing_token t
             WHERE (t.seller, t.network, t.contract, t.token_id) = (shop.account_listing_address(k.owner), k.net, k.addr, k.tok::numeric)
             ORDER BY t.kind LIMIT 1) q
         -- The owner's index bumps on the row's network, read only while its cursor is not caught up.
         CROSS JOIN LATERAL (SELECT CASE WHEN {caught} THEN 0::smallint ELSE (
             SELECT coalesce(bit_or(v.bit), 0)::smallint FROM shop.account_listing_venue v
             WHERE v.network = q.network AND EXISTS (
                 SELECT FROM shop.trade_event e
                 WHERE e.network = q.network AND e.marketplace_address = v.address
                   AND e.block_number > {t_fold} AND e.new_index IS NOT NULL
                   AND (e.kind = 'contract_index_increased'
                        OR (e.kind = 'signer_index_increased' AND e.caller = k.owner)))) END AS bumped) b
         CROSS JOIN LATERAL (SELECT o.* FROM shop.account_listing_offer o
             WHERE (o.seller, o.network, o.contract, o.token_id) = (q.seller, q.network, q.contract, q.token_id)
               AND {live}
             ORDER BY o.created_at DESC, o.trade_id::text, o.amount, o.beneficiary LIMIT 1) w
         WHERE {backing}",
        shift = super::catalog::ITEM_ID_SHIFT,
        caught = by_chain("c_eth", "c_matic"),
        t_fold = by_chain("t_eth", "t_matic"),
        live = offer_live_sql("$1", "$2", "b.bumped"),
        backing = backing_sql(true),
    )))
    .bind(instant)
    .bind(since)
    .bind(nets)
    .bind(addrs)
    .bind(tokens)
    .bind(owners)
    .fetch_all(conn)
    .await?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                (r.get("net"), r.get("addr"), r.get("tok")),
                super::orders::trade_row_order(r),
            )
        })
        .collect())
}

/// What the index role does with the rows (`ACCOUNT_LISTINGS`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Switch {
    /// Stop capture and serving ([`stop`]); turning it on again rebuilds.
    Off,
    /// Install and build; keep the exact reader.
    Build,
    /// Install, build and serve the Account page from the rows.
    #[default]
    Serve,
}

impl std::str::FromStr for Switch {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Ok(match s {
            "off" => Self::Off,
            "build" => Self::Build,
            "serve" => Self::Serve,
            other => bail!("ACCOUNT_LISTINGS is serve, build or off, not {other:?}"),
        })
    }
}

/// How long one install waits for a table's in-flight writers.
const INSTALL_LOCK_TIMEOUT: &str = "2s";
/// Install passes a build makes before it leaves busy tables to the next run.
const INSTALL_ROUNDS: usize = 30;
/// How long a build waits for writers older than its capture start.
const SETTLE_DEADLINE: Duration = Duration::from_secs(600);
/// How often the index role checks the rows are built and served.
const BUILD_INTERVAL: Duration = Duration::from_secs(600);

fn sql_code(e: &sqlx::Error) -> Option<String> {
    e.as_database_error()
        .and_then(|d| d.code())
        .map(|c| c.into_owned())
}

/// Install what `shop.account_listing_installs` lists on existing tables
/// (capture triggers, TRUNCATE guards, the flagged-contracts index), each in
/// its own transaction that waits at most [`INSTALL_LOCK_TIMEOUT`] for the
/// table's writers. Returns (created, still missing): a busy table is left
/// for a later round, and no transaction ever holds two tables.
pub async fn install(pool: &PgPool) -> Result<(usize, usize)> {
    let installs: Vec<(String, String, String)> =
        sqlx::query_as("SELECT relation, object, ddl FROM shop.account_listing_installs()")
            .fetch_all(pool)
            .await?;
    let (mut created, mut missing) = (0, 0);
    for (relation, object, ddl) in installs {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE tgname = $2 AND tgrelid = to_regclass($1))
                    OR EXISTS (SELECT FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                               WHERE n.nspname = 'shop' AND c.relname = $2 AND c.relkind = 'i')",
        )
        .bind(&relation)
        .bind(&object)
        .fetch_one(pool)
        .await?;
        if present {
            continue;
        }
        let mut tx = pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SET LOCAL lock_timeout = '{INSTALL_LOCK_TIMEOUT}'"
        )))
        .execute(&mut *tx)
        .await?;
        match sqlx::raw_sql(sqlx::AssertSqlSafe(ddl))
            .execute(&mut *tx)
            .await
        {
            Ok(_) => {
                tx.commit().await?;
                created += 1;
            }
            // Busy: another round. Created meanwhile by another installer
            // (an index racing another's insert into the catalog: 23505): done.
            Err(e) if sql_code(&e).as_deref() == Some("55P03") => missing += 1,
            Err(e) if matches!(sql_code(&e).as_deref(), Some("42710" | "42P07" | "23505")) => {}
            Err(e) => return Err(e).with_context(|| format!("installing {object} on {relation}")),
        }
    }
    Ok((created, missing))
}

/// Build the rows from the sources and mark them built: install, turn
/// capture on, wait for every writer older than that, then recompute every
/// key with an open order or an NFT order's sent leg, page by page under the
/// writers' identities. Returns the build's epoch. Interrupted, the next
/// build starts over; this one's pages and finalizer are then refused.
pub async fn build(pool: &PgPool) -> Result<i64> {
    // Detach the lock-owning connection so a cancelled build drops its
    // session lock before another can start.
    let mut lock = pool.acquire().await?.detach();
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('shop.account_listing_build', 0))",
    )
    .fetch_one(&mut lock)
    .await?;
    ensure!(locked, "another Account listing build is already running");
    // Capture must not start while a source lacks its trigger.
    let mut missing = usize::MAX;
    for round in 0..INSTALL_ROUNDS {
        missing = install(pool).await?.1;
        if missing == 0 {
            break;
        }
        if round + 1 < INSTALL_ROUNDS {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    ensure!(
        missing == 0,
        "{missing} Account listing installs still wait on busy tables; a later run retries"
    );
    let c = constants();
    let mut tx = pool.begin().await?;
    let (build_id, epoch): (i64, i64) = sqlx::query_as(
        "SELECT build_id, epoch FROM shop.account_listing_begin($1, $2, $3, $4, $5, $6)",
    )
    .bind(&c.registrar)
    .bind(&c.land_registry)
    .bind(&c.estate_registry)
    .bind(&c.land_backed)
    .bind(c.eth_chain)
    .bind(c.matic_chain)
    .fetch_one(&mut *tx)
    .await
    .context("starting the Account listing build")?;
    sqlx::query("DELETE FROM shop.account_listing_venue")
        .execute(&mut *tx)
        .await?;
    for venue in &c.venues {
        let parts: Vec<&str> = venue.split('|').collect();
        sqlx::query(
            "INSERT INTO shop.account_listing_venue (network, chain_id, address, requires_digest, bit)
             VALUES ($1, $2::bigint, $3, $4::boolean, $5::smallint)",
        )
        .bind(parts[0])
        .bind(parts[1])
        .bind(parts[2])
        .bind(parts[3])
        .bind(parts[4])
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    // A writer that read capture off, uncaptured, may still be running: the
    // capture point is taken now that the start has committed, and the pages
    // read that writer's rows only once it has ended.
    let marked: bool = sqlx::query_scalar("SELECT shop.account_listing_capture_mark()")
        .fetch_one(pool)
        .await?;
    ensure!(
        marked,
        "Account listing capture was turned off during the build start"
    );
    let started = Instant::now();
    while !sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_capture_settled()")
        .fetch_one(pool)
        .await?
    {
        ensure!(
            started.elapsed() < SETTLE_DEADLINE,
            "writers older than the Account listing capture start are still running; a later run retries"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // The stamp, then a settle: a captured writer whose commit phase read the
    // sources before a start-window writer committed has ended before the
    // enumeration; a REPEATABLE READ one with an older snapshot fails to
    // serialize. The build covers the overflows up to the stamp.
    let stamped: Vec<(String, i64)> =
        sqlx::query_as("SELECT network, dirty FROM shop.account_listing_stamp()")
            .fetch_all(pool)
            .await?;
    settle(pool, "build").await?;
    let keys: i64 = sqlx::query_scalar("SELECT shop.account_listing_build_enumerate($1, $2)")
        .bind(build_id)
        .bind(epoch)
        .fetch_one(pool)
        .await
        .context("enumerating the Account listing build")?;
    tracing::info!(epoch, keys, "Account listings: build enumerated");
    let pages = run_pages(pool, |conn| {
        Box::pin(async move {
            sqlx::query_scalar("SELECT shop.account_listing_build_page($1, $2, $3)")
                .bind(build_id)
                .bind(epoch)
                .bind(PAGE_KEYS)
                .fetch_one(conn)
                .await
        })
    })
    .await
    .context("an Account listing build page")?;
    let (nets, dirty): (Vec<String>, Vec<i64>) = stamped.into_iter().unzip();
    // Every row of a finished build was written under the token row trigger,
    // so its epoch's rows have this binary's shape: recorded in the
    // transaction that marks it built.
    let mut tx = pool.begin().await?;
    let finished: bool =
        sqlx::query_scalar("SELECT shop.account_listing_build_finish($1, $2, $3, $4)")
            .bind(build_id)
            .bind(epoch)
            .bind(&nets)
            .bind(&dirty)
            .fetch_one(&mut *tx)
            .await?;
    if !finished {
        bail!("the Account listing build {build_id} was superseded");
    }
    sqlx::query(
        "UPDATE shop.account_listing_state SET rows_version = $3 WHERE singleton AND build_id = $1 AND epoch = $2",
    )
    .bind(build_id)
    .bind(epoch)
    .bind(ROWS_VERSION)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(epoch, keys, pages, "Account listings: build pages done");
    Ok(epoch)
}

/// Wait until every transaction that began before now has ended: the point
/// is the id of a transaction that begins after the change to settle
/// committed (`shop.account_listing_settled`). Errors after
/// [`SETTLE_DEADLINE`]; the next run retries.
async fn settle(pool: &PgPool, what: &str) -> Result<()> {
    let point: i64 = sqlx::query_scalar("SELECT txid_current()")
        .fetch_one(pool)
        .await?;
    let started = Instant::now();
    let mut logged = false;
    while !sqlx::query_scalar::<_, bool>("SELECT shop.account_listing_settled($1)")
        .bind(point)
        .fetch_one(pool)
        .await?
    {
        ensure!(
            started.elapsed() < SETTLE_DEADLINE,
            "the Account listing {what} settle still waits for older transactions; a later run retries"
        );
        if !logged && started.elapsed() > Duration::from_secs(5) {
            tracing::info!(
                what,
                "Account listings: settle waits for older transactions"
            );
            logged = true;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Ok(())
}

/// Run recompute pages until one takes no key. Each page is a READ
/// COMMITTED transaction whose statement takes the next keys of a list and
/// whose commit phase recomputes them. A page whose commit fails to serialize
/// (an identity that appeared below the held ones) runs again; its keys
/// went back to the list with its rollback. Returns the pages committed.
async fn run_pages<F>(pool: &PgPool, page: F) -> Result<u64>
where
    F: for<'c> Fn(
        &'c mut PgConnection,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = sqlx::Result<i32>> + Send + 'c>,
    >,
{
    let mut pages = 0u64;
    loop {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        let taken = page(&mut tx).await?;
        if taken == 0 {
            tx.rollback().await?;
            return Ok(pages);
        }
        match tx.commit().await {
            Ok(()) => pages += 1,
            Err(e) if sql_code(&e).as_deref() == Some("40001") => {}
            Err(e) => return Err(e).context("committing an Account listing page"),
        }
    }
}

/// The recompute job's pass over every dirty network: a settle after its
/// `dirty`, one enumeration, the pages, then `clean` moves to that `dirty`
/// unless another pass or overflow came in (the next run starts over).
/// Nothing runs while capture is off or nothing is built. Exports the
/// networks' gauges before the passes and after them, failed or not, so a
/// network whose passes keep failing shows its dirty age rising.
pub async fn recompute(pool: &PgPool) -> Result<()> {
    export_network_gauges(pool).await?;
    let passes = recompute_dirty(pool).await;
    let exported = export_network_gauges(pool).await;
    passes.and(exported)
}

async fn recompute_dirty(pool: &PgPool) -> Result<()> {
    let (capturing, built): (bool, bool) =
        sqlx::query_as("SELECT capturing, built FROM shop.account_listing_state WHERE singleton")
            .fetch_one(pool)
            .await?;
    if capturing && built {
        for net in NETWORKS {
            let dirty: bool = sqlx::query_scalar(
                "SELECT dirty > clean FROM shop.account_listing_network WHERE network = $1",
            )
            .bind(net)
            .fetch_one(pool)
            .await?;
            if dirty {
                pass(pool, net).await?;
            }
        }
    }
    Ok(())
}

/// One pass over `net` (see [`recompute`]). Returns whether it is clean.
pub async fn pass(pool: &PgPool, net: &str) -> Result<bool> {
    let started = Instant::now();
    let (pass_id, dirty): (i64, i64) =
        sqlx::query_as("SELECT pass, dirty FROM shop.account_listing_pass_start($1)")
            .bind(net)
            .fetch_one(pool)
            .await?;
    tracing::info!(
        network = net,
        pass = pass_id,
        dirty,
        "Account listings: recompute pass started"
    );
    settle(pool, "recompute").await?;
    let settled_s = started.elapsed().as_secs_f64();
    let keys: i64 = sqlx::query_scalar("SELECT shop.account_listing_pass_enumerate($1, $2)")
        .bind(net)
        .bind(pass_id)
        .fetch_one(pool)
        .await
        .context("enumerating an Account listing pass")?;
    let enumerated_s = started.elapsed().as_secs_f64();
    let net_owned = net.to_owned();
    let pages = run_pages(pool, move |conn| {
        let net = net_owned.clone();
        Box::pin(async move {
            sqlx::query_scalar("SELECT shop.account_listing_pass_page($1, $2, $3)")
                .bind(net)
                .bind(pass_id)
                .bind(PAGE_KEYS)
                .fetch_one(conn)
                .await
        })
    })
    .await
    .context("an Account listing pass page")?;
    let clean: bool = sqlx::query_scalar("SELECT shop.account_listing_pass_finish($1, $2, $3)")
        .bind(net)
        .bind(pass_id)
        .bind(dirty)
        .fetch_one(pool)
        .await?;
    let elapsed_s = started.elapsed().as_secs_f64();
    if clean {
        tracing::info!(
            network = net,
            pass = pass_id,
            keys,
            pages,
            settle_s = settled_s,
            enumerate_s = enumerated_s - settled_s,
            elapsed_s,
            "Account listings: recompute pass done; the network is clean"
        );
    } else {
        tracing::info!(
            network = net,
            pass = pass_id,
            keys,
            pages,
            elapsed_s,
            "Account listings: recompute pass superseded, or another overflow came in; the next pass starts over"
        );
    }
    Ok(clean)
}

/// The networks' gauges: how long each has been dirty (0 when clean), and
/// its cumulative overflows by reason. Gauges, not counters: the values are
/// the cluster's, read from the database by whichever replica holds the
/// recompute job's lease.
async fn export_network_gauges(pool: &PgPool) -> Result<()> {
    let rows: Vec<(String, f64, f64, f64)> = sqlx::query_as(
        "SELECT network::text,
                CASE WHEN dirty > clean THEN coalesce(extract(epoch FROM clock_timestamp() - dirty_since), 0)::float8
                     ELSE 0 END,
                overflow_captures::float8, overflow_collections::float8
         FROM shop.account_listing_network ORDER BY network",
    )
    .fetch_all(pool)
    .await?;
    for (network, age, captures, collections) in rows {
        dcl_metrics::gauge!("catalyst_account_listing_dirty_age_seconds", "network" => network.clone())
            .set(age);
        dcl_metrics::gauge!("catalyst_account_listing_overflows", "network" => network.clone(), "reason" => "captures")
            .set(captures);
        dcl_metrics::gauge!("catalyst_account_listing_overflows", "network" => network, "reason" => "collections")
            .set(collections);
    }
    Ok(())
}

/// One pass of the index role's job. Under [`Switch::Off`], stop capture and
/// serving ([`stop`]). Otherwise install what is missing, build when nothing
/// is built (or the built rows' constants are not this binary's, or an
/// install was missing while capturing), and under [`Switch::Serve`] serve
/// the rows once [`parity`] finds no difference, unless an operator's
/// rollback holds them ([`rollback`]). A rebuild stops serving first. Safe to
/// interrupt anywhere: the next pass starts over.
pub async fn ensure(state: &super::MarketplaceState, switch: Switch) -> Result<()> {
    let pool = &state.pool;
    if switch == Switch::Off {
        if stop(pool).await? {
            tracing::info!("Account listings: capture and serving stopped (ACCOUNT_LISTINGS=off)");
        }
        return Ok(());
    }
    let (capturing, built, serving, held, current): (bool, bool, bool, bool, bool) = {
        let mut conn = pool.acquire().await?;
        let row = sqlx::query(
            "SELECT capturing, built, serving, held FROM shop.account_listing_state WHERE singleton",
        )
        .fetch_one(&mut *conn)
        .await?;
        let current = !matches!(
            mode(&mut conn, Utc::now()).await?,
            Mode::Exact("configuration_cutover")
        );
        (
            row.get("capturing"),
            row.get("built"),
            row.get("serving"),
            row.get("held"),
            current,
        )
    };
    let (created, missing) = install(pool).await?;
    if created > 0 {
        tracing::info!(created, missing, "Account listings: installed");
    }
    let rebuild = !built || !current || (capturing && created > 0);
    let epoch = if rebuild {
        if missing > 0 {
            bail!(
                "{missing} Account listing installs still wait on busy tables; a later pass retries"
            );
        }
        // New rows are served only after the check below.
        if serving {
            deactivate(pool).await?;
        }
        tracing::info!(
            built,
            current,
            capturing,
            created,
            "Account listings: build started"
        );
        let started = Instant::now();
        let epoch = build(pool).await?;
        tracing::info!(
            epoch,
            elapsed_s = started.elapsed().as_secs(),
            "Account listings: build finished"
        );
        epoch
    } else {
        sqlx::query_scalar("SELECT epoch FROM shop.account_listing_state WHERE singleton")
            .fetch_one(pool)
            .await?
    };
    // While a network is dirty the reader falls back anyway, and the rows may
    // differ from the exact reader until the recompute job's pass ends.
    let dirty: bool = sqlx::query_scalar(
        "SELECT coalesce(bool_or(dirty > clean), false) FROM shop.account_listing_network",
    )
    .fetch_one(pool)
    .await?;
    match switch {
        Switch::Serve if held => {
            tracing::info!(
                epoch,
                "Account listings: built, not served: an operator's rollback holds them"
            );
        }
        Switch::Serve if (rebuild || !serving) && dirty => {
            tracing::info!(
                epoch,
                "Account listings: built, not served yet: a network is being recomputed"
            );
        }
        Switch::Serve if rebuild || !serving => {
            if let Some(difference) = parity(state, epoch).await? {
                tracing::warn!(epoch, %difference, "the Account listing rows differ from the exact reader; not serving them");
                bail!(
                    "the Account listing rows of epoch {epoch} differ from the exact reader: {difference}"
                );
            }
            tracing::info!(epoch, "Account listings: parity check passed");
            if serve(pool, epoch).await? {
                tracing::info!(epoch, "Account listings: serving");
            } else {
                tracing::info!(
                    epoch,
                    "Account listings: not served: held by a rollback, or superseded"
                );
            }
        }
        Switch::Serve => {}
        Switch::Build | Switch::Off => {
            if serving {
                deactivate(pool).await?;
                tracing::info!(
                    epoch,
                    "Account listings: serving stopped (ACCOUNT_LISTINGS=build)"
                );
            }
        }
    }
    // Served or not, the built rows take this binary's shape.
    let started = Instant::now();
    if let Some(pages) = reshape(pool, epoch).await? {
        tracing::info!(
            epoch,
            pages,
            elapsed_s = started.elapsed().as_secs(),
            rows_version = ROWS_VERSION,
            "Account listings: reshape finished"
        );
    }
    Ok(())
}

/// Give the built rows of `epoch` this binary's shape ([`ROWS_VERSION`])
/// without a rebuild, while every page keeps serving: under the build lock (a
/// running build skips it), a settle, one enumeration of the keys of the
/// older rows, then pages at a build's cadence ([`run_pages`]) that recompute
/// them in their commit phase, and the finish that records the shape. Only
/// the catalogue's reads wait on it ([`catalog_mode`]). Returns the pages, or
/// `None` when the rows already had the shape or a build holds the lock.
/// Interrupted, or finished while an older row is left (a page past the
/// commit phase's bounds, recomputed by the network's pass), the next run
/// enumerates again.
async fn reshape(pool: &PgPool, epoch: i64) -> Result<Option<u64>> {
    let shape: Option<i32> = sqlx::query_scalar(
        "SELECT rows_version FROM shop.account_listing_state WHERE singleton AND built AND epoch = $1",
    )
    .bind(epoch)
    .fetch_optional(pool)
    .await?
    .flatten();
    if shape.is_some_and(|shape| shape >= ROWS_VERSION) {
        return Ok(None);
    }
    // Detached, as in `build`: a cancelled reshape drops its session lock.
    let mut lock = pool.acquire().await?.detach();
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('shop.account_listing_build', 0))",
    )
    .fetch_one(&mut lock)
    .await?;
    if !locked {
        tracing::info!(
            epoch,
            "Account listings: reshape skipped, a build is running"
        );
        return Ok(None);
    }
    settle(pool, "reshape").await?;
    let keys: i64 = sqlx::query_scalar("SELECT shop.account_listing_reshape_enumerate($1)")
        .bind(epoch)
        .fetch_one(pool)
        .await
        .context("enumerating the Account listing reshape")?;
    tracing::info!(epoch, keys, from = ?shape, to = ROWS_VERSION, "Account listings: reshape enumerated");
    let pages = run_pages(pool, |conn| {
        Box::pin(async move {
            sqlx::query_scalar("SELECT shop.account_listing_reshape_page($1, $2)")
                .bind(epoch)
                .bind(PAGE_KEYS)
                .fetch_one(conn)
                .await
        })
    })
    .await
    .context("an Account listing reshape page")?;
    let finished: bool = sqlx::query_scalar("SELECT shop.account_listing_reshape_finish($1, $2)")
        .bind(epoch)
        .bind(ROWS_VERSION)
        .fetch_one(pool)
        .await?;
    ensure!(
        finished,
        "the Account listing reshape of epoch {epoch} left older rows or was superseded; a later run retries"
    );
    Ok(Some(pages))
}

/// Sellers [`parity`] always reads: the most listed tokens in the rows.
const PARITY_LARGEST: i64 = 3;
/// Sellers [`parity`] picks at random from the sources, so a seller the
/// rows lost entirely can be picked too.
const PARITY_RANDOM: usize = 6;
/// The next open legacy order's seller, or v3 NFT order's signer, from a
/// random address on, wrapping around.
const PARITY_RANDOM_SQL: [&str; 2] = [
    "(SELECT lower(seller) FROM shop.nft_order WHERE status = 'open' AND seller >= $1 ORDER BY seller LIMIT 1)
     UNION ALL (SELECT lower(seller) FROM shop.nft_order WHERE status = 'open' ORDER BY seller LIMIT 1) LIMIT 1",
    "(SELECT lower(signer) FROM shop.trades WHERE type = 'public_nft_order' AND signer >= $1 ORDER BY signer LIMIT 1)
     UNION ALL (SELECT lower(signer) FROM shop.trades WHERE type = 'public_nft_order' ORDER BY signer LIMIT 1) LIMIT 1",
];

/// Compare the Account page of a sample of sellers through both readers
/// before `epoch` is served: the sellers with the most listed tokens in the
/// rows and a few picked at random from the open orders. Each seller's first
/// page, its total and its v3 orders are read by the exact reader and from
/// the rows on one repeatable-read snapshot, at one instant. Returns the
/// first difference.
pub async fn parity(state: &super::MarketplaceState, epoch: i64) -> Result<Option<String>> {
    let pool = &state.pool;
    let mut sellers: Vec<String> = sqlx::query_scalar(
        "SELECT shop.account_listing_address_text(seller) FROM shop.account_listing_token
         WHERE owner_match GROUP BY seller ORDER BY count(*) DESC, seller LIMIT $1",
    )
    .bind(PARITY_LARGEST)
    .fetch_all(pool)
    .await?;
    for i in 0..PARITY_RANDOM {
        let from: String = sqlx::query_scalar("SELECT '0x' || md5(random()::text)")
            .fetch_one(pool)
            .await?;
        let seller: Option<String> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(PARITY_RANDOM_SQL[i % 2]))
                .bind(from)
                .fetch_optional(pool)
                .await?;
        if let Some(seller) = seller.filter(|s| !sellers.contains(s)) {
            sellers.push(seller);
        }
    }
    for seller in &sellers {
        if let Some(difference) = seller_parity(state, epoch, seller).await? {
            return Ok(Some(format!("seller {seller}: {difference}")));
        }
    }
    Ok(None)
}

/// One seller's first page through both readers, as the route serves it.
async fn seller_parity(
    state: &super::MarketplaceState,
    epoch: i64,
    seller: &str,
) -> Result<Option<String>> {
    let pairs: Vec<(String, String)> = [
        ("owner", seller),
        ("isOnSale", "true"),
        ("first", "24"),
        ("skip", "0"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let f = super::nfts::parse_filters(&pairs)
        .map_err(|_| anyhow::anyhow!("the Account page filters do not parse"))?;
    let sources = super::nft_reads::Sources {
        collections: true,
        names: true,
        land: state.land_network().is_some(),
    };
    let now = Utc::now();
    let mut tx = state.pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut pages = Vec::new();
    for generation in [None, Some(epoch)] {
        let f = super::nfts::NftFilters {
            account_generation: generation,
            ..f.clone()
        };
        let (mut page, total) =
            super::nft_reads::list_page_on(state, &f, 24, 0, sources, &mut tx, now)
                .await
                .map_err(|r| anyhow::anyhow!("the Account page read answered {}", r.status()))?;
        let wanted: Vec<_> = page
            .iter()
            .filter(|r| r.order.is_none())
            .map(|r| {
                (
                    r.nft.network.db_name().to_owned(),
                    r.nft.contract_address.to_ascii_lowercase(),
                    r.nft.token_id.clone(),
                    r.nft.owner.to_ascii_lowercase(),
                )
            })
            .collect();
        let mut orders = match generation {
            Some(_) => {
                trade_orders(
                    &mut tx,
                    now.naive_utc(),
                    super::trades::mirrored_since(&state.settings, now.naive_utc()),
                    &wanted,
                )
                .await?
            }
            None => {
                super::orders::open_trade_orders_on(state, &mut *tx, &wanted, now.naive_utc())
                    .await?
            }
        };
        for row in &mut page {
            if row.order.is_none() {
                row.order = orders.remove(&(
                    row.nft.network.db_name().to_owned(),
                    row.nft.contract_address.to_ascii_lowercase(),
                    row.nft.token_id.clone(),
                ));
                row.nft.active_order_id = row.order.as_ref().map(|o| o.id.clone());
            }
        }
        pages.push((serde_json::to_value(&page)?, total));
    }
    tx.rollback().await?;
    let ((exact, exact_total), (rows, rows_total)) = (&pages[0], &pages[1]);
    if exact_total != rows_total {
        return Ok(Some(format!(
            "the exact total is {exact_total}, the rows' {rows_total}"
        )));
    }
    let (exact, rows) = (
        exact.as_array().map(Vec::as_slice).unwrap_or_default(),
        rows.as_array().map(Vec::as_slice).unwrap_or_default(),
    );
    if exact.len() != rows.len() {
        return Ok(Some(format!(
            "the exact page has {} rows, the rows' {}",
            exact.len(),
            rows.len()
        )));
    }
    Ok(exact
        .iter()
        .zip(rows)
        .position(|(a, b)| a != b)
        .map(|i| format!("the pages differ at row {i}")))
}

/// The index role's jobs on a mainnet catalogue (the Account page reads the
/// rows there only): [`ensure`] every [`BUILD_INTERVAL`], and [`recompute`]
/// every [`RECOMPUTE_INTERVAL`].
pub(super) fn spawn_build(
    state: &std::sync::Arc<super::MarketplaceState>,
    jobs: &crate::jobs::Jobs,
) {
    if state.settings.catalogue() != super::nft_index::Catalogue::Mainnet {
        return;
    }
    let switch = state.settings.market.indexes.account_listings;
    let pool = state.pool.clone();
    let state = state.clone();
    jobs.spawn_periodic_leased(
        "account-listings-build",
        crate::jobs::PeriodicCfg::every(BUILD_INTERVAL)
            .with_jitter(Duration::from_secs(60))
            .with_error_backoff(Duration::from_secs(600)),
        move |_ctx| {
            let state = state.clone();
            async move { ensure(&state, switch).await }
        },
    );
    jobs.spawn_periodic_leased(
        "account-listings-recompute",
        crate::jobs::PeriodicCfg::every(RECOMPUTE_INTERVAL)
            .with_error_backoff(Duration::from_secs(60)),
        move |_ctx| {
            let pool = pool.clone();
            async move { recompute(&pool).await }
        },
    );
}

/// An operator's activation: serve the built rows of `epoch`, and lift a
/// rollback's hold.
pub async fn activate(pool: &PgPool, epoch: i64) -> Result<()> {
    let updated = sqlx::query(
        "UPDATE shop.account_listing_state SET serving = true, held = false WHERE singleton AND built AND epoch = $1",
    )
    .bind(epoch)
    .execute(pool)
    .await?
    .rows_affected();
    ensure!(
        updated == 1,
        "Account listing epoch {epoch} is not the built one"
    );
    Ok(())
}

/// The job's activation: serve the built rows of `epoch` unless a rollback
/// holds them (checked in the same statement). Returns whether they are
/// served.
async fn serve(pool: &PgPool, epoch: i64) -> Result<bool> {
    Ok(sqlx::query(
        "UPDATE shop.account_listing_state SET serving = true WHERE singleton AND built AND epoch = $1 AND NOT held",
    )
    .bind(epoch)
    .execute(pool)
    .await?
    .rows_affected()
        == 1)
}

/// Stop serving: the exact reader answers; capture continues.
pub async fn deactivate(pool: &PgPool) -> Result<()> {
    sqlx::query("UPDATE shop.account_listing_state SET serving = false WHERE singleton")
        .execute(pool)
        .await?;
    Ok(())
}

/// An operator's rollback: stop serving and hold it, so the job builds but
/// does not serve again until [`activate`]. Capture continues.
pub async fn rollback(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "UPDATE shop.account_listing_state SET serving = false, held = true WHERE singleton",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Stop capture and serving (`shop.account_listing_stop`): the capture
/// triggers and the commit phase do nothing from the next commit on.
/// Turning it on again takes a build, which clears the rows. Returns whether
/// anything was on.
pub async fn stop(pool: &PgPool) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT shop.account_listing_stop()")
        .fetch_one(pool)
        .await?)
}

/// The periodic pruner: once capture is on, rows and offers expired
/// [`PRUNE_MARGIN`] ago go ([`prune`]); unreferenced missing entries are
/// recomputed every [`MISSING_INTERVAL`] ([`recompute_missing`]).
pub(super) fn spawn_prune(
    state: &std::sync::Arc<super::MarketplaceState>,
    jobs: &crate::jobs::Jobs,
) {
    let pool = state.pool.clone();
    jobs.spawn_periodic_leased(
        "account-listings-missing",
        crate::jobs::PeriodicCfg::every(MISSING_INTERVAL)
            .with_error_backoff(Duration::from_secs(600)),
        move |_ctx| {
            let pool = pool.clone();
            async move { recompute_missing(&pool).await }
        },
    );
    let pool = state.pool.clone();
    jobs.spawn_periodic_leased(
        "account-listings-prune",
        crate::jobs::PeriodicCfg::every(PRUNE_INTERVAL)
            .with_jitter(Duration::from_secs(60))
            .with_error_backoff(Duration::from_secs(3600)),
        move |_ctx| {
            let pool = pool.clone();
            async move {
                let capturing: bool = sqlx::query_scalar(
                    "SELECT capturing FROM shop.account_listing_state WHERE singleton",
                )
                .fetch_one(&pool)
                .await?;
                if capturing {
                    prune(&pool, Utc::now().naive_utc() - PRUNE_MARGIN).await?;
                }
                Ok(())
            }
        },
    );
}

/// Raise the watermark to `before` and drop the rows and offers expired by
/// it, batch by batch, each batch's keys recomputed under their identities.
/// Also recomputes the catalogue keys of unreferenced missing entries.
pub async fn prune(pool: &PgPool, before: NaiveDateTime) -> Result<u64> {
    let (mut pruned, mut batches) = (0u64, 0usize);
    loop {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        let (n, more): (i32, bool) =
            sqlx::query_as("SELECT named, more FROM shop.account_listing_prune($1, $2)")
                .bind(before)
                .bind(PRUNE_BATCH)
                .fetch_one(&mut *tx)
                .await?;
        match tx.commit().await {
            Ok(()) => {}
            Err(e) if sql_code(&e).as_deref() == Some("40001") => continue,
            Err(e) => return Err(e.into()),
        }
        pruned += u64::try_from(n)?;
        batches += 1;
        if !more {
            break;
        }
        if batches >= MAX_BATCHES {
            tracing::warn!(
                pruned,
                batches,
                "Account listings: prune stopped at its batch cap; the next run continues"
            );
            break;
        }
    }
    recompute_missing(pool).await?;
    Ok(pruned)
}

/// Recompute the missing entries no row references, under their collections'
/// exclusive identities, at READ COMMITTED (exactly), a bounded batch of
/// collections at a time. Nothing to do is one read of the (normally empty)
/// missing set.
pub async fn recompute_missing(pool: &PgPool) -> Result<()> {
    let (mut batches, mut retries) = (0usize, 0usize);
    loop {
        let mut tx = pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await?;
        let (named, more): (i32, bool) =
            sqlx::query_as("SELECT named, more FROM shop.account_listing_gc_missing()")
                .fetch_one(&mut *tx)
                .await?;
        match tx.commit().await {
            Ok(()) => {}
            Err(e) if retries < 3 && sql_code(&e).as_deref() == Some("40001") => {
                retries += 1;
                continue;
            }
            Err(e) => return Err(e.into()),
        }
        batches += 1;
        if !more {
            break;
        }
        if batches >= MAX_BATCHES {
            tracing::warn!(
                named,
                batches,
                "Account listings: missing-set sweep stopped at its batch cap; the next run continues"
            );
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "account_listing_tests.rs"]
mod tests;
