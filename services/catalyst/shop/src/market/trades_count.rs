//! The trades mirror's status counts (`GET /v1/trades-mirror`'s
//! `mirroredTrades` and `localTrades`): the sums of
//! `shop.trades_count_deltas`. `shop.trades`' statement triggers append one
//! row to it per statement that changes a count, in the writer's
//! transaction, so no writer updates a row another writer holds.
//! [`fold`] (the `trades-count-fold` job, every [`FOLD_EVERY`]) replaces the
//! rows its snapshot sees with one row of their sum; [`recount`]
//! (`catalyst shop recount-trades`) replaces them with a count of
//! `shop.trades`. Both pin READ COMMITTED as their first statement and take
//! the table's advisory transaction lock before the statement that rewrites
//! it, so that statement's snapshot follows the other's commit. Folds alone
//! would be exact without the lock (a row another fold deleted is skipped
//! once that fold commits); the recount is not: a fold committed after its
//! snapshot would leave its row beside the recount's.

use std::time::Duration;

use serde::Serialize;
use sqlx::PgPool;

/// How often the `trades-count-fold` job folds the deltas.
pub const FOLD_EVERY: Duration = Duration::from_secs(60);

/// The lock the fold, the recount and an offline TRUNCATE of `shop.trades`
/// take before they rewrite `shop.trades_count_deltas`.
const LOCK_SQL: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended('shop.trades_count_deltas', 0))";

/// One statement, so one snapshot: the rows before a fold or its one row,
/// never both. A seq scan, so it reads the table's pages, dead rows included.
pub(crate) const READ_SQL: &str = "SELECT coalesce(sum(mirrored), 0)::bigint, coalesce(sum(local), 0)::bigint \
     FROM shop.trades_count_deltas";

/// Deletes the rows its snapshot sees, when there are two or more, and
/// inserts their sum: a row committed later, or still in flight, stays for
/// the next fold. Returns the rows it deleted.
const FOLD_SQL: &str = "WITH gone AS ( \
         DELETE FROM shop.trades_count_deltas \
         WHERE (SELECT count(*) FROM shop.trades_count_deltas) > 1 \
         RETURNING mirrored, local \
     ), folded AS ( \
         INSERT INTO shop.trades_count_deltas (mirrored, local) \
         SELECT sum(mirrored), sum(local) FROM gone HAVING count(*) > 0 \
     ) \
     SELECT count(*) FROM gone";

/// Deletes the rows its snapshot sees and inserts a count of `shop.trades`
/// from the same snapshot: each delta commits with its trade, so the deltas
/// it deletes and the trades it counts are the same commits, and a writer
/// that commits later keeps its row.
const RECOUNT_SQL: &str = "WITH gone AS ( \
         DELETE FROM shop.trades_count_deltas RETURNING mirrored, local \
     ), counted AS ( \
         SELECT count(*) FILTER (WHERE mirrored_from IS NOT NULL) AS mirrored, \
                count(*) FILTER (WHERE mirrored_from IS NULL) AS local \
         FROM shop.trades \
     ), put AS ( \
         INSERT INTO shop.trades_count_deltas (mirrored, local) SELECT mirrored, local FROM counted \
     ) \
     SELECT (SELECT coalesce(sum(mirrored), 0)::bigint FROM gone), \
            (SELECT coalesce(sum(local), 0)::bigint FROM gone), \
            (SELECT count(*) FROM gone), c.mirrored, c.local \
     FROM counted c";

/// The two counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub mirrored: i64,
    pub local: i64,
}

/// What a [`recount`] replaced and what it wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Recounted {
    /// The counts the replaced rows summed to.
    pub before: Counts,
    /// The counts of `shop.trades`.
    pub after: Counts,
    /// The rows it replaced.
    pub rows_replaced: i64,
}

/// `(mirrored, local)`.
pub async fn read(pool: &PgPool) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(READ_SQL).fetch_one(pool).await
}

/// READ COMMITTED as the transaction's first statement: under REPEATABLE
/// READ the snapshot would be fixed before the lock's wait, and the
/// statement after it would miss, or fail on, the rows the other side
/// rewrote.
async fn pin_read_committed(
    tx: &mut sqlx::PgConnection,
    lock_timeout: &str,
    statement_timeout: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "SELECT set_config('lock_timeout', $1, true), set_config('statement_timeout', $2, true)",
    )
    .bind(lock_timeout)
    .bind(statement_timeout)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The fold's statements in `tx`, which must not have run any yet; the
/// caller commits.
pub(crate) async fn fold_in(tx: &mut sqlx::PgConnection) -> Result<i64, sqlx::Error> {
    pin_read_committed(tx, "5s", "30s").await?;
    sqlx::query(LOCK_SQL).execute(&mut *tx).await?;
    sqlx::query_scalar(FOLD_SQL).fetch_one(&mut *tx).await
}

/// Folds the deltas into one row; returns the rows folded.
/// `catalyst_shop_trades_count_folded_deltas_total` counts the counting
/// statements' rows among them ([`deltas_folded`]).
pub async fn fold(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let folded = fold_in(&mut tx).await?;
    tx.commit().await?;
    dcl_metrics::counter!("catalyst_shop_trades_count_folded_deltas_total")
        .increment(deltas_folded(folded));
    Ok(folded)
}

/// The counting statements' rows among the `rows` a fold deleted: all but
/// the one row that held the counts before it (the seed's, the last fold's
/// or a recount's). A fold acts only on two rows or more. The first fold
/// after an offline TRUNCATE, which left no such row, counts one short.
fn deltas_folded(rows: i64) -> u64 {
    u64::try_from(rows - 1).unwrap_or(0)
}

/// The recount's statements in `tx`, which must not have run any yet, with
/// its `ops.admin_audit` row as `actor`; the caller commits. It takes
/// `shop.trades` before the advisory lock, the order an offline TRUNCATE
/// takes them in.
pub(crate) async fn recount_in(
    tx: &mut sqlx::PgConnection,
    actor: &str,
) -> Result<Recounted, sqlx::Error> {
    pin_read_committed(tx, "30s", "600s").await?;
    sqlx::query("LOCK TABLE shop.trades IN ACCESS SHARE MODE")
        .execute(&mut *tx)
        .await?;
    sqlx::query(LOCK_SQL).execute(&mut *tx).await?;
    let (before_mirrored, before_local, rows_replaced, mirrored, local): (i64, i64, i64, i64, i64) =
        sqlx::query_as(RECOUNT_SQL).fetch_one(&mut *tx).await?;
    let recounted = Recounted {
        before: Counts {
            mirrored: before_mirrored,
            local: before_local,
        },
        after: Counts { mirrored, local },
        rows_replaced,
    };
    sqlx::query(
        "INSERT INTO ops.admin_audit (actor, domain, action, target, detail) \
         VALUES ($1, 'market', 'trades-count.recount', 'shop.trades_count_deltas', $2)",
    )
    .bind(actor)
    .bind(sqlx::types::Json(recounted))
    .execute(&mut *tx)
    .await?;
    Ok(recounted)
}

/// Replaces the deltas with an exact count of `shop.trades`, recorded in
/// `ops.admin_audit` as `actor`. Writers are not blocked; a fold waits for
/// it, up to its lock timeout (a pass that times out is retried).
pub async fn recount(pool: &PgPool, actor: &str) -> Result<Recounted, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let recounted = recount_in(&mut tx, actor).await?;
    tx.commit().await?;
    Ok(recounted)
}

/// The `trades-count-fold` job: one fleet-wide fold every [`FOLD_EVERY`].
/// The lease only spares duplicate work: a pass of a process that lost it
/// still folds exactly.
pub fn spawn(jobs: &crate::jobs::Jobs, pool: PgPool) {
    jobs.spawn_periodic_leased(
        "trades-count-fold",
        crate::jobs::PeriodicCfg::every(FOLD_EVERY).with_error_backoff(FOLD_EVERY * 10),
        move |_ctx| {
            let pool = pool.clone();
            async move {
                fold(&pool).await?;
                Ok(())
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{listings, trades};
    use std::time::Duration;

    /// The stored counts, and the counts of `shop.trades` itself.
    async fn counts(pool: &PgPool) -> ((i64, i64), (i64, i64)) {
        let stored = read(pool).await.unwrap();
        let scanned = sqlx::query_as(
            "SELECT count(*) FILTER (WHERE mirrored_from IS NOT NULL), count(*) FILTER (WHERE mirrored_from IS NULL) \
             FROM shop.trades",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        (stored, scanned)
    }

    /// The stored counts, asserted equal to a scan.
    async fn exact(pool: &PgPool, label: &str) -> (i64, i64) {
        let (stored, scanned) = counts(pool).await;
        assert_eq!(stored, scanned, "{label}");
        stored
    }

    async fn rows(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM shop.trades_count_deltas")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// `n` trades signed `{prefix}{i}`, mirrored or local, in one statement.
    fn insert_trades(prefix: &str, n: i64, mirrored: bool) -> String {
        let (from, at) = if mirrored {
            ("'upstream'", "now()")
        } else {
            ("NULL", "NULL")
        };
        format!(
            "INSERT INTO shop.trades (chain_id, network, checks, signature, hashed_signature, signer, type, \
                 created_at, effective_since, expires_at, mirrored_from, mirrored_at) \
             SELECT 137, 'MATIC', '{{}}'::jsonb, '{prefix}' || i, '{prefix}' || i, \
                 '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bid', now(), now(), now() + interval '1 day', {from}, {at} \
             FROM generate_series(1, {n}) i"
        )
    }

    async fn run<'e>(executor: impl sqlx::PgExecutor<'e>, sql: String) {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone()))
            .execute(executor)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    /// A pool on `pool`'s database whose transactions default to `isolation`.
    async fn at(pool: &PgPool, isolation: &str) -> PgPool {
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(3)
            .connect_with(
                (*pool.connect_options())
                    .clone()
                    .options([("default_transaction_isolation", isolation)]),
            )
            .await
            .unwrap()
    }

    const ISOLATIONS: [&str; 2] = ["read committed", "repeatable read"];

    /// An idle fold counts nothing; an acting one counts every row but the
    /// one that held the counts.
    #[test]
    fn a_fold_counts_the_statements_it_folded() {
        assert_eq!(deltas_folded(0), 0);
        assert_eq!(deltas_folded(2), 1);
        assert_eq!(deltas_folded(5_001), 5_000);
    }

    /// `fut`, which must finish within 10 seconds: it waits on no lock.
    async fn promptly<T>(label: &str, fut: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), fut)
            .await
            .unwrap_or_else(|_| panic!("{label} waited"))
    }

    /// A session of this database waiting on a lock, within 30 s: the
    /// counts' advisory lock, or a row the other side deleted when the lock
    /// is missing.
    async fn waiting_on_the_lock(pool: &PgPool) {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let n: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock'",
                )
                .fetch_one(pool)
                .await
                .unwrap();
                if n > 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a session waits on a lock");
    }

    /// The counts follow every way `shop.trades` changes, each equal to a
    /// scan before and after a fold: mirrored and local inserts, an upsert
    /// that inserts nothing, the TS import's upsert that turns a mirrored
    /// row local, an update of other columns, an update that sets
    /// `mirrored_from`, a delete of both kinds and an offline truncate. A
    /// fold leaves one row.
    #[tokio::test]
    async fn the_mirror_counts_follow_every_trade_write() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts").await else {
            return;
        };
        let pool = &db.pool;
        let step = |label: &'static str, sql: String| async move {
            run(pool, sql).await;
            let written = exact(pool, label).await;
            fold(pool).await.unwrap();
            assert_eq!(exact(pool, label).await, written, "{label}: folded");
            assert!(rows(pool).await <= 1, "{label}: one row after the fold");
            written
        };
        assert_eq!(counts(pool).await, ((0, 0), (0, 0)));
        assert_eq!(step("mirrored", insert_trades("m", 3, true)).await, (3, 0));
        assert_eq!(step("local", insert_trades("l", 2, false)).await, (3, 2));
        assert_eq!(
            step(
                "nothing inserted",
                format!(
                    "{} ON CONFLICT (hashed_signature) DO NOTHING",
                    insert_trades("m", 1, true)
                )
            )
            .await,
            (3, 2)
        );
        assert_eq!(
            step(
                "imported over a mirrored row",
                "INSERT INTO shop.trades (id, chain_id, network, checks, signature, hashed_signature, signer, type, \
                     created_at, effective_since, expires_at) \
                 SELECT id, chain_id, network, checks, signature, hashed_signature, signer, type, created_at, \
                     effective_since, expires_at FROM shop.trades WHERE signature = 'm1' \
                 ON CONFLICT (id) DO UPDATE SET mirrored_from = NULL, mirrored_at = NULL"
                    .to_owned()
            )
            .await,
            (2, 3)
        );
        assert_eq!(
            step(
                "other columns",
                "UPDATE shop.trades SET expires_at = expires_at + interval '1 hour'".to_owned()
            )
            .await,
            (2, 3)
        );
        assert_eq!(
            step(
                "mirrored again",
                "UPDATE shop.trades SET mirrored_from = 'upstream', mirrored_at = now() WHERE signature = 'l1'"
                    .to_owned()
            )
            .await,
            (3, 2)
        );
        assert_eq!(
            step(
                "deleted",
                "DELETE FROM shop.trades WHERE signature IN ('m2', 'l2')".to_owned()
            )
            .await,
            (2, 1)
        );
        assert_eq!(
            step(
                "offline truncate",
                "BEGIN; SET LOCAL shop.trade_listing_offline_reset = 'on'; TRUNCATE shop.trades CASCADE; COMMIT;"
                    .to_owned()
            )
            .await,
            (0, 0)
        );
        assert_eq!(rows(pool).await, 0, "an offline truncate leaves no row");
        db.drop().await;
    }

    /// A statement that changes neither count appends no row: an upsert
    /// that inserts nothing, updates that keep every row's provenance, and a
    /// delete of no row.
    #[tokio::test]
    async fn a_statement_that_changes_no_count_appends_nothing() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_no_row").await else {
            return;
        };
        let pool = &db.pool;
        run(pool, insert_trades("m", 2, true)).await;
        fold(pool).await.unwrap();
        assert_eq!(rows(pool).await, 1);
        for sql in [
            format!(
                "{} ON CONFLICT (hashed_signature) DO NOTHING",
                insert_trades("m", 1, true)
            ),
            "UPDATE shop.trades SET expires_at = expires_at + interval '1 hour' WHERE signature = 'm1'"
                .to_owned(),
            "UPDATE shop.trades SET mirrored_at = now() WHERE signature = 'm2'".to_owned(),
            "DELETE FROM shop.trades WHERE signature = 'none'".to_owned(),
        ] {
            run(pool, sql.clone()).await;
            assert_eq!(rows(pool).await, 1, "{sql}");
        }
        assert_eq!(exact(pool, "unchanged").await, (2, 0));
        db.drop().await;
    }

    /// An upstream head the mirror's `insert_trade` takes.
    fn head(signature: &str) -> trades::UpstreamTradeHead {
        let now = chrono::Utc::now();
        trades::UpstreamTradeHead {
            id: uuid::Uuid::new_v4().to_string(),
            network: "MATIC".into(),
            chain_id: 137,
            signature: signature.into(),
            hashed_signature: signature.into(),
            checks: serde_json::json!({}),
            signer: "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            trade_type: "bid".into(),
            expires_at: now + chrono::Duration::days(1),
            effective_since: now,
            created_at: now,
            contract: String::new(),
        }
    }

    /// The three writers of `shop.trades` (listing creation, the mirror's
    /// `insert_trade` and the TS import's upsert), on pools that default to
    /// READ COMMITTED and to REPEATABLE READ, while another writer holds a
    /// counted insert: none waits for it, none fails to serialize, though
    /// listing creation and the import take their snapshots before another
    /// writer's count commits, and the counts are exact.
    #[tokio::test]
    async fn concurrent_trade_writers_both_count() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_race").await else {
            return;
        };
        let pool = &db.pool;
        let marketplace = listings::offchain_marketplace_v3(137).unwrap();
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            let mut holder = pool.begin().await.unwrap();
            run(&mut *holder, insert_trades(&format!("h{n}_"), 1, true)).await;

            // Listing creation: its snapshot is taken by the duplicate check.
            let mut trade = listings::test_support::parse(
                &listings::test_support::trade_json_on(
                    &listings::test_support::signer().address().to_checksum(None),
                    "0x00",
                    137,
                )
                .replace(r#""salt": "0x1234""#, &format!(r#""salt": "0x7{n}""#)),
            );
            trade.sent[0].token_id = Some(format!("4{n}"));
            listings::test_support::sign(&mut trade, &marketplace);
            let now = chrono::Utc::now().naive_utc();
            let mut listing = iso.begin().await.unwrap();
            listings::refuse_duplicate_open(&mut listing, &trade, "MATIC", None, now)
                .await
                .unwrap();

            // The mirror, while the holder holds its count.
            let mirrored = head(&format!("mirrored{n}"));
            assert!(
                promptly(
                    isolation,
                    trades::insert_trade(&iso, &mirrored, &[], "upstream")
                )
                .await
                .unwrap(),
                "{isolation}: the mirror inserts"
            );
            holder.commit().await.unwrap();

            promptly(isolation, async {
                listings::insert_trade(&mut *listing, &trade, "MATIC", marketplace.address)
                    .await
                    .unwrap_or_else(|e| panic!("{isolation}: listing creation: {e:?}"));
                listing.commit().await.unwrap();
            })
            .await;

            // The import: its snapshot precedes another writer's commit, and
            // its upsert turns the mirrored copy local.
            let mut import = iso.begin().await.unwrap();
            run(&mut *import, "SELECT 1".to_owned()).await;
            run(pool, insert_trades(&format!("w{n}_"), 1, false)).await;
            promptly(isolation, async {
                sqlx::query(
                    "INSERT INTO shop.trades (id, chain_id, network, checks, signature, hashed_signature, signer, type, \
                         created_at, effective_since, expires_at) \
                     SELECT id, chain_id, network, checks, signature, hashed_signature, signer, type, created_at, \
                         effective_since, expires_at FROM shop.trades WHERE id = $1::uuid \
                     ON CONFLICT (id) DO UPDATE SET mirrored_from = NULL, mirrored_at = NULL \
                     WHERE shop.trades.hashed_signature = EXCLUDED.hashed_signature",
                )
                .bind(&mirrored.id)
                .execute(&mut *import)
                .await
                .unwrap_or_else(|e| panic!("{isolation}: the import: {e}"));
                import.commit().await.unwrap();
            })
            .await;
            iso.close().await;
            exact(pool, isolation).await;
        }
        // Per isolation: the holder's mirrored trade, and the listing, the
        // other writer's and the imported trade local.
        assert_eq!(exact(pool, "both").await, (2, 6));
        db.drop().await;
    }

    /// A trade still in flight when a fold runs is not folded, and counts
    /// itself once it commits; the next fold takes it.
    #[tokio::test]
    async fn a_fold_leaves_what_its_snapshot_cannot_see() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_fold").await else {
            return;
        };
        let pool = &db.pool;
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            run(pool, insert_trades(&format!("a{n}_"), 3, true)).await;
            run(pool, insert_trades(&format!("b{n}_"), 2, false)).await;
            let mut holder = iso.begin().await.unwrap();
            run(&mut *holder, insert_trades(&format!("c{n}_"), 1, true)).await;
            assert!(promptly(isolation, fold(&iso)).await.unwrap() >= 2);
            assert_eq!(rows(pool).await, 1, "{isolation}: folded");
            holder.commit().await.unwrap();
            assert_eq!(rows(pool).await, 2, "{isolation}: the held trade's row");
            exact(pool, isolation).await;
            assert_eq!(fold(&iso).await.unwrap(), 2, "{isolation}: the next fold");
            assert_eq!(rows(pool).await, 1);
            exact(pool, isolation).await;
            iso.close().await;
        }
        assert_eq!(exact(pool, "both").await, (8, 4));
        db.drop().await;
    }

    /// A fold that finds another fold holding the lock waits, then folds
    /// what that fold left and what committed meanwhile, once.
    #[tokio::test]
    async fn two_folds_at_once_count_once() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_folds").await else {
            return;
        };
        let pool = &db.pool;
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            run(pool, insert_trades(&format!("a{n}_"), 3, true)).await;
            run(pool, insert_trades(&format!("b{n}_"), 2, false)).await;
            let mut first = iso.begin().await.unwrap();
            assert!(fold_in(&mut first).await.unwrap() >= 2);
            let second = tokio::spawn({
                let iso = iso.clone();
                async move { fold(&iso).await }
            });
            waiting_on_the_lock(pool).await;
            run(pool, insert_trades(&format!("c{n}_"), 1, true)).await;
            first.commit().await.unwrap();
            assert_eq!(
                second.await.unwrap().unwrap(),
                2,
                "{isolation}: the first fold's row and the later trade's"
            );
            assert_eq!(rows(pool).await, 1);
            exact(pool, isolation).await;
            iso.close().await;
        }
        db.drop().await;
    }

    /// The reason for the lock: a recount that finds a fold holding it,
    /// paused after its statement, waits for that fold's commit, then
    /// replaces its row with the count. Without the lock the recount's
    /// snapshot would miss the fold's row and keep it beside the count.
    #[tokio::test]
    async fn a_recount_waits_for_a_fold_in_progress() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_recount_fold").await
        else {
            return;
        };
        let pool = &db.pool;
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            run(pool, insert_trades(&format!("a{n}_"), 3, true)).await;
            run(pool, insert_trades(&format!("b{n}_"), 2, false)).await;
            let mut folding = iso.begin().await.unwrap();
            assert!(fold_in(&mut folding).await.unwrap() >= 2);
            let recount = tokio::spawn({
                let iso = iso.clone();
                async move { recount(&iso, "test").await }
            });
            waiting_on_the_lock(pool).await;
            folding.commit().await.unwrap();
            let recounted = recount.await.unwrap().unwrap();
            assert_eq!(recounted.rows_replaced, 1, "{isolation}: the fold's row");
            assert_eq!(recounted.before, recounted.after, "{isolation}");
            assert_eq!(rows(pool).await, 1);
            exact(pool, isolation).await;
            iso.close().await;
        }
        db.drop().await;
    }

    /// A fold that finds a recount holding the lock waits for it, then
    /// folds the recount's row with what committed meanwhile.
    #[tokio::test]
    async fn a_fold_waits_for_a_recount_in_progress() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_fold_recount").await
        else {
            return;
        };
        let pool = &db.pool;
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            run(pool, insert_trades(&format!("a{n}_"), 3, true)).await;
            let mut recounting = iso.begin().await.unwrap();
            recount_in(&mut recounting, "test").await.unwrap();
            let folding = tokio::spawn({
                let iso = iso.clone();
                async move { fold(&iso).await }
            });
            waiting_on_the_lock(pool).await;
            run(pool, insert_trades(&format!("b{n}_"), 2, false)).await;
            recounting.commit().await.unwrap();
            assert_eq!(
                folding.await.unwrap().unwrap(),
                2,
                "{isolation}: the recount's row and the later trades'"
            );
            assert_eq!(rows(pool).await, 1);
            exact(pool, isolation).await;
            iso.close().await;
        }
        db.drop().await;
    }

    /// A recount replaces drifted rows with the count of `shop.trades`, and
    /// records what it replaced in `ops.admin_audit`.
    #[tokio::test]
    async fn a_recount_repairs_drifted_counts() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_recount").await else {
            return;
        };
        let pool = &db.pool;
        run(pool, insert_trades("m", 3, true)).await;
        run(pool, insert_trades("l", 2, false)).await;
        run(
            pool,
            "INSERT INTO shop.trades_count_deltas (mirrored, local) VALUES (100, -7)".to_owned(),
        )
        .await;
        let recounted = recount(pool, "tester").await.unwrap();
        assert_eq!(
            recounted.before,
            Counts {
                mirrored: 103,
                local: -5
            }
        );
        assert_eq!(
            recounted.after,
            Counts {
                mirrored: 3,
                local: 2
            }
        );
        assert_eq!(exact(pool, "recounted").await, (3, 2));
        assert_eq!(rows(pool).await, 1);
        let audited: (String, serde_json::Value) = sqlx::query_as(
            "SELECT actor, detail FROM ops.admin_audit \
             WHERE domain = 'market' AND action = 'trades-count.recount'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(audited.0, "tester");
        assert_eq!(audited.1["after"]["mirrored"], 3, "{}", audited.1);
        assert_eq!(audited.1["before"]["local"], -5, "{}", audited.1);
        db.drop().await;
    }

    /// A recount waits for no writer: a trade in flight across it is not in
    /// its count, and counts itself once it commits.
    #[tokio::test]
    async fn a_recount_keeps_a_writer_that_commits_after_it() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_recount_held").await
        else {
            return;
        };
        let pool = &db.pool;
        for (n, isolation) in ISOLATIONS.into_iter().enumerate() {
            let iso = at(pool, isolation).await;
            run(pool, insert_trades(&format!("a{n}_"), 2, true)).await;
            let mut holder = iso.begin().await.unwrap();
            run(&mut *holder, insert_trades(&format!("h{n}_"), 1, false)).await;
            promptly(isolation, recount(&iso, "test")).await.unwrap();
            holder.commit().await.unwrap();
            exact(pool, isolation).await;
            iso.close().await;
        }
        assert_eq!(exact(pool, "both").await, (4, 2));
        db.drop().await;
    }

    /// The read is a seq scan of `shop.trades_count_deltas` alone, and its
    /// buffers are the table's pages: before a fold over 5,000 single-trade
    /// statements, after it (one live row, the dead ones still on their
    /// pages) and after a VACUUM (the folded row on the last page keeps the
    /// table from shrinking).
    #[tokio::test]
    async fn the_mirror_counts_read_the_table_pages() {
        let Some(db) = crate::test_db::OwnDatabase::create("trade_counts_pages").await else {
            return;
        };
        let pool = &db.pool;
        run(
            pool,
            "ALTER TABLE shop.trades_count_deltas SET (autovacuum_enabled = false)".to_owned(),
        )
        .await;
        run(
            pool,
            "DO $$ BEGIN FOR i IN 1..5000 LOOP \
                 INSERT INTO shop.trades (chain_id, network, checks, signature, hashed_signature, signer, type, \
                     created_at, effective_since, expires_at, mirrored_from, mirrored_at) \
                 VALUES (137, 'MATIC', '{}'::jsonb, 'p' || i, 'p' || i, \
                     '0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 'bid', now(), now(), now() + interval '1 day', \
                     CASE WHEN i % 2 = 0 THEN 'upstream' END, CASE WHEN i % 2 = 0 THEN now() END); \
             END LOOP; END $$"
                .to_owned(),
        )
        .await;
        let measure = |label: &'static str| async move {
            let plan: serde_json::Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {READ_SQL}"
            )))
            .fetch_one(pool)
            .await
            .unwrap();
            let pages: i64 = sqlx::query_scalar(
                "SELECT pg_relation_size('shop.trades_count_deltas') / current_setting('block_size')::bigint",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            let mut scans = Vec::new();
            let mut stack = vec![&plan[0]["Plan"]];
            while let Some(node) = stack.pop() {
                if let Some(relation) = node.get("Relation Name") {
                    scans.push((
                        node["Node Type"].as_str().unwrap().to_owned(),
                        relation.as_str().unwrap().to_owned(),
                        node["Shared Hit Blocks"].as_i64().unwrap()
                            + node["Shared Read Blocks"].as_i64().unwrap(),
                    ));
                }
                if let Some(children) = node.get("Plans").and_then(|p| p.as_array()) {
                    stack.extend(children);
                }
            }
            assert_eq!(scans.len(), 1, "{label}: {scans:?}");
            let (kind, relation, buffers) = scans.pop().unwrap();
            assert_eq!(
                (kind.as_str(), relation.as_str()),
                ("Seq Scan", "trades_count_deltas"),
                "{label}"
            );
            assert_eq!(
                buffers, pages,
                "{label}: the read's buffers are the table's pages"
            );
            eprintln!("trades counts read, {label}: {buffers} buffers, {pages} pages");
            buffers
        };
        assert_eq!(
            rows(pool).await,
            5_001,
            "the seed's row and one per statement"
        );
        let before = measure("before the fold").await;
        assert!(before > 1, "{before}");
        assert_eq!(fold(pool).await.unwrap(), 5_001);
        assert_eq!(rows(pool).await, 1, "one live row after the fold");
        measure("after the fold").await;
        run(pool, "VACUUM shop.trades_count_deltas".to_owned()).await;
        measure("after a vacuum").await;
        assert_eq!(exact(pool, "folded").await, (2_500, 2_500));
        db.drop().await;
    }
}
