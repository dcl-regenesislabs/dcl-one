//! The queue-driven bids fold against main's, which re-derived over all
//! history the open bids an acceptance invalidated and the bids without a
//! seller: both statements run on the same database at every step (main's
//! rolled back, this one committed) and must leave the same rows.

use super::*;
use sqlx::PgConnection;

/// The bids fold before the queues (main's `FOLD_BIDS_SQL`), verbatim: the
/// oracle.
const MAIN_FOLD_BIDS_SQL: &str = concat!(
    include_str!("../bid_fold_nft.sql"),
    "touched AS (
    SELECT contract_address, token_id, buyer AS bidder FROM shop.sale_event
    WHERE network = $1 AND block_number > $2 AND kind <> 'mint'
    UNION
    SELECT b.contract_address, b.token_id, b.bidder FROM shop.nft_bid b
    WHERE b.network = $1 AND b.status = 'open' AND EXISTS (
        SELECT 1 FROM shop.sale_event a
        WHERE a.network = $1 AND a.contract_address = b.contract_address AND a.token_id = b.token_id
          AND a.kind = 'bid_accepted' AND (a.block_number, a.log_index) > (b.created_block, b.created_log_index))
    UNION
    SELECT b.contract_address, b.token_id, b.bidder FROM shop.nft_bid b
    WHERE b.network = $1 AND $5::bigint IS NOT NULL AND b.created_block > $5
    UNION
    SELECT b.contract_address, b.token_id, b.bidder FROM shop.nft_bid b
    WHERE b.network = $1 AND b.seller IS NULL AND b.created_block <= (SELECT indexed FROM nft) AND EXISTS (
        SELECT 1 FROM shop.nft_event n
        WHERE n.network = $1 AND n.contract_address = b.contract_address AND n.token_id = b.token_id
          AND n.kind = 'transfer' AND (n.block_number, n.log_index) < (b.created_block, b.created_log_index))
), created AS (
    SELECT DISTINCT ON (e.contract_address, e.token_id, e.buyer)
        e.contract_address, e.token_id, e.buyer AS bidder, e.bid_id, e.price, e.expires_at,
        e.block_number, e.log_index, e.block_time, e.fingerprint
    FROM touched t
    JOIN shop.sale_event e ON e.network = $1 AND e.contract_address = t.contract_address
        AND e.token_id = t.token_id AND e.buyer = t.bidder AND e.kind = 'bid_created'
    ORDER BY e.contract_address, e.token_id, e.buyer, e.block_number DESC, e.log_index DESC
)
",
    include_str!("../bid_fold_rows.sql")
);

/// A collection with transfers walked from its start.
const C1: &str = "0x00000000000000000000000000000000000000b1";
/// A collection the walk took late, owed a backfill until it completes.
const C2: &str = "0x00000000000000000000000000000000000000b2";
/// A collection the walk took late, owed a backfill, deleted by a rewind.
const C3: &str = "0x00000000000000000000000000000000000000b3";
const EVE: &str = "0x000000000000000000000000000000000000e0e0";
const BIDS: &str = "0x00000000000000000000000000000000000000bd";

/// One stored bid row, as both folds write it.
type Bid = (
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    i64,
    i64,
    Option<String>,
);

async fn bids(conn: &mut PgConnection) -> Vec<Bid> {
    sqlx::query_as(
        "SELECT network, contract_address, token_id::text, bidder, seller, status, price::text, \
                expires_at, created_block, updated_block, fingerprint \
         FROM shop.nft_bid ORDER BY network, contract_address, token_id, bidder",
    )
    .fetch_all(conn)
    .await
    .unwrap()
}

/// A sale event: a bid's creation, acceptance (with its seller) or
/// cancellation.
#[allow(clippy::too_many_arguments, reason = "one event's columns")]
async fn sale(
    pool: &PgPool,
    net: &str,
    kind: &str,
    contract: &str,
    token: u64,
    bidder: &str,
    seller: Option<&str>,
    bid: u8,
    block: i64,
    log: i32,
) {
    let priced = kind != "bid_cancelled";
    sqlx::query(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, bid_id, buyer, seller, price, expires_at, tx_hash, fingerprint) \
         VALUES ($1, $2, $3, $2 * 10, $4, $5, $6, $7::numeric, $8, $9, $10, $11::numeric, $12, $13, $14)",
    )
    .bind(net)
    .bind(block)
    .bind(log)
    .bind(kind)
    .bind(BIDS)
    .bind(contract)
    .bind(token.to_string())
    .bind(format!("0x{bid:064x}"))
    .bind(bidder)
    .bind(seller)
    .bind(priced.then(|| "7".to_string()))
    .bind((kind == "bid_created").then_some(1_700_000_000_i64))
    .bind(format!("0x{:064x}", block * 1_000 + i64::from(log)))
    .bind((kind == "bid_created").then(|| "0x".to_string()))
    .execute(pool)
    .await
    .unwrap();
}

async fn created(pool: &PgPool, contract: &str, token: u64, bidder: &str, bid: u8, block: i64) {
    sale(
        pool,
        "matic",
        "bid_created",
        contract,
        token,
        bidder,
        None,
        bid,
        block,
        0,
    )
    .await;
}

/// A transfer of `token` in the nft log, at `block`.
#[allow(clippy::too_many_arguments, reason = "one transfer's columns")]
async fn transfer(
    pool: &PgPool,
    net: &str,
    contract: &str,
    token: u64,
    from: &str,
    to: &str,
    block: i64,
    log: i32,
) {
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, from_address, to_address) \
         VALUES ($1, $2, $3, $2 * 10, 'transfer', $4, $4, $5::numeric, $6, $7)",
    )
    .bind(net)
    .bind(block)
    .bind(log)
    .bind(contract)
    .bind(token.to_string())
    .bind(from)
    .bind(to)
    .execute(pool)
    .await
    .unwrap();
}

/// The nft walk of `net` at `block`, bound to its mainnet chain.
async fn walk_to(pool: &PgPool, net: &str, block: i64) {
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, chain_id, start_block, last_block, full_history) \
         VALUES ('nft', $1, CASE $1 WHEN 'matic' THEN 137 ELSE 1 END, 1, $2, true) \
         ON CONFLICT (indexer, network) DO UPDATE SET last_block = EXCLUDED.last_block",
    )
    .bind(net)
    .bind(block)
    .execute(pool)
    .await
    .unwrap();
}

/// A contract the walk took at `walked_from`, owed a backfill from
/// `backfill_from`, read up to `backfilled_to`.
async fn late_contract(
    pool: &PgPool,
    contract: &str,
    walked_from: i64,
    backfill_from: i64,
    backfilled_to: Option<i64>,
) {
    sqlx::query(
        "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block, backfilled_to_block) \
         VALUES ('matic', $1, $2, $3, $4)",
    )
    .bind(contract)
    .bind(walked_from)
    .bind(backfill_from)
    .bind(backfilled_to)
    .execute(pool)
    .await
    .unwrap();
}

async fn count(pool: &PgPool, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Main's fold at `since` in a transaction rolled back, then this fold
/// committed: the same rows, the same count written, Polygon's queues
/// drained and the mark at the walk's block. The rows written.
async fn fold_both(pool: &PgPool, owner: &chain_walk::Owner, since: Option<i64>) -> u64 {
    let mut tx = pool.begin().await.unwrap();
    let recheck_from: Option<i64> = sqlx::query_scalar(
        "SELECT min(from_block) FROM shop.bid_seller_recheck WHERE network = 'matic'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let main_rows = sqlx::query(MAIN_FOLD_BIDS_SQL)
        .bind("matic")
        .bind(since.unwrap_or(-1))
        .bind(owner.chain_id)
        .bind(chain_walk::INDEXER_NFT)
        .bind(recheck_from)
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    let main_bids = bids(&mut tx).await;
    tx.rollback().await.unwrap();

    let rows = sales_index::fold(pool, since, owner).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(
        bids(&mut conn).await,
        main_bids,
        "since {since:?}: the same rows"
    );
    assert_eq!(rows, main_rows, "since {since:?}: the same rows written");
    for queue in [
        "bid_seller_queue",
        "bid_seller_recheck_contract",
        "bid_acceptance_queue",
        "bid_seller_recheck",
    ] {
        let left = count(
            pool,
            &format!("SELECT count(*) FROM shop.{queue} WHERE network = 'matic'"),
        )
        .await;
        assert_eq!(left, 0, "since {since:?}: {queue} drained");
    }
    let (mark, walked): (Option<i64>, i64) = sqlx::query_as(
        "SELECT (SELECT nft_indexed FROM shop.bid_fold_mark WHERE network = 'matic'), \
                (SELECT last_block FROM shop.chain_cursor WHERE indexer = 'nft' AND network = 'matic')",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        mark,
        Some(walked),
        "since {since:?}: the mark is the walk's block"
    );
    rows
}

/// An earlier binary's fold at `since`, committed: main's statement, then
/// the rewind rows it read deleted, as its `fold_in` does. It reads none of
/// the queues and leaves the mark as it is.
async fn old_fold(pool: &PgPool, owner: &chain_walk::Owner, since: i64) -> u64 {
    let mut tx = pool.begin().await.unwrap();
    let (ids, from): (Option<Vec<i64>>, Option<i64>) = sqlx::query_as(
        "SELECT array_agg(id), min(from_block) FROM shop.bid_seller_recheck WHERE network = 'matic'",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let rows = sqlx::query(MAIN_FOLD_BIDS_SQL)
        .bind("matic")
        .bind(since)
        .bind(owner.chain_id)
        .bind(chain_walk::INDEXER_NFT)
        .bind(from)
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    if let Some(ids) = ids {
        sqlx::query("DELETE FROM shop.bid_seller_recheck WHERE id = ANY($1)")
            .bind(&ids)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    rows
}

/// The sales walk of Polygon at `block`.
async fn sales_walk_to(pool: &PgPool, block: i64) {
    sqlx::query("UPDATE shop.chain_cursor SET last_block = $1 WHERE indexer = 'sales' AND network = 'matic'")
        .bind(block)
        .execute(pool)
        .await
        .unwrap();
}

async fn status(pool: &PgPool, contract: &str, token: u64, bidder: &str) -> String {
    sqlx::query_scalar(
        "SELECT status FROM shop.nft_bid WHERE network = 'matic' AND contract_address = $1 \
         AND token_id = $2::numeric AND bidder = $3",
    )
    .bind(contract)
    .bind(token.to_string())
    .bind(bidder)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The seller of the bid `bidder` holds on `token`.
async fn seller(pool: &PgPool, contract: &str, token: u64, bidder: &str) -> Option<String> {
    sqlx::query_scalar(
        "SELECT seller FROM shop.nft_bid WHERE network = 'matic' AND contract_address = $1 \
         AND token_id = $2::numeric AND bidder = $3",
    )
    .bind(contract)
    .bind(token.to_string())
    .bind(bidder)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Every step of the walks that changes what a bid row should hold, folded
/// both ways: a first full fold, an idle pass, an acceptance that drops the
/// token's other open bids, the walk passing a bid whose seller it then
/// knows, a transfer written below the walk (a repair), a backfill that
/// completes, a rewind that deletes an owed contract, the walk passing a
/// bid again after it, the walk out of service and back, and a full fold.
#[tokio::test]
async fn the_queued_bid_fold_writes_what_the_full_scan_writes() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 1_000).await;
    walk_to(pool, "ethereum", 1_000).await;
    // Owned since its mint: BOB's bid names ALICE.
    transfer(pool, "matic", C1, 1, ZERO, ALICE, 100, 0).await;
    created(pool, C1, 1, BOB, 0x01, 200).await;
    // CARL and EVE bid on token 2; an acceptance later drops EVE's.
    transfer(pool, "matic", C1, 2, ZERO, ALICE, 101, 0).await;
    created(pool, C1, 2, CARL, 0x02, 300).await;
    created(pool, C1, 2, EVE, 0x03, 320).await;
    // DAVE bids past the walk: no seller yet.
    created(pool, C1, 3, DAVE, 0x04, 1_200).await;
    // A bid on a token the walk has no transfer for.
    created(pool, C1, 5, BOB, 0x05, 250).await;
    // C2: walked from 500, owed a backfill from 100; one transfer walked.
    late_contract(pool, C2, 500, 100, None).await;
    transfer(pool, "matic", C2, 4, ZERO, CARL, 550, 0).await;
    created(pool, C2, 4, DAVE, 0x06, 600).await;
    // C3: walked from 900, owed a backfill read up to 300, one transfer read.
    late_contract(pool, C3, 900, 100, Some(300)).await;
    transfer(pool, "matic", C3, 6, ZERO, EVE, 200, 0).await;
    created(pool, C3, 6, BOB, 0x07, 400).await;
    // Ethereum's own rows: a Polygon fold leaves them and their queue.
    transfer(pool, "ethereum", C1, 9, ZERO, ALICE, 10, 0).await;

    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    assert!(
        fold_both(pool, &owner, None).await > 0,
        "the first fold writes every bid"
    );
    assert_eq!(seller(pool, C1, 1, BOB).await.as_deref(), Some(ALICE));
    assert_eq!(seller(pool, C1, 3, DAVE).await, None, "past the walk");
    assert_eq!(seller(pool, C2, 4, DAVE).await, None, "owed a backfill");
    assert_eq!(seller(pool, C3, 6, BOB).await, None, "owed a backfill");
    let mut since = 1_200;

    assert_eq!(fold_both(pool, &owner, Some(since)).await, 0, "idle");

    // ALICE accepts CARL's bid: EVE's is dropped.
    sale(
        pool,
        "matic",
        "bid_accepted",
        C1,
        2,
        CARL,
        Some(ALICE),
        0x02,
        1_300,
        0,
    )
    .await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 2);
    since = 1_300;

    // The walk passes DAVE's bid: its window writes the transfer before it
    // advances, as `commit_window` does.
    transfer(pool, "matic", C1, 3, ZERO, CARL, 1_100, 0).await;
    walk_to(pool, "matic", 1_500).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 1);
    assert_eq!(seller(pool, C1, 3, DAVE).await.as_deref(), Some(CARL));

    // A repair writes token 5's transfer far below the walk.
    transfer(pool, "matic", C1, 5, ZERO, EVE, 120, 0).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 1);
    assert_eq!(seller(pool, C1, 5, BOB).await.as_deref(), Some(EVE));

    // C2's backfill reads its history, then completes.
    transfer(pool, "matic", C2, 4, ALICE, DAVE, 150, 0).await;
    sqlx::query(
        "UPDATE shop.nft_contract SET backfilled_to_block = 300 WHERE contract_address = $1",
    )
    .bind(C2)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 0, "still owed");
    sqlx::query(
        "UPDATE shop.nft_contract SET backfilled_to_block = 499 WHERE contract_address = $1",
    )
    .bind(C2)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        fold_both(pool, &owner, Some(since)).await,
        1,
        "backfill done"
    );
    assert_eq!(seller(pool, C2, 4, DAVE).await.as_deref(), Some(CARL));

    // The nft walk rewinds to 800, as `NftIndex::rewind` does: its log and
    // the contracts it took past the point go, C3 with them (still owed),
    // and the bids created past the point are rechecked.
    for sql in [
        "DELETE FROM shop.nft_event WHERE network = 'matic' AND block_number > 800",
        "DELETE FROM shop.nft_contract WHERE network = 'matic' AND walked_from_block > 800",
        "INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ('matic', 800)",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    walk_to(pool, "matic", 800).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 2);
    assert_eq!(seller(pool, C1, 3, DAVE).await, None, "past the walk again");
    assert_eq!(
        seller(pool, C3, 6, BOB).await.as_deref(),
        Some(EVE),
        "no longer owed: the transfer read before the rewind names the owner"
    );

    // The walk passes DAVE's bid again.
    transfer(pool, "matic", C1, 3, ZERO, CARL, 1_100, 0).await;
    walk_to(pool, "matic", 1_600).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 1);
    assert_eq!(seller(pool, C1, 3, DAVE).await.as_deref(), Some(CARL));

    // The walk goes out of service (quarantined) and back.
    created(pool, C1, 7, CARL, 0x08, 1_400).await;
    transfer(pool, "matic", C1, 7, ZERO, BOB, 130, 0).await;
    sqlx::query("UPDATE shop.chain_cursor SET quarantined_at = timezone('UTC', now()), quarantine_reason = 'test' \
         WHERE indexer = 'nft' AND network = 'matic'")
        .execute(pool)
        .await
        .unwrap();
    // Neither fold can read a seller while the walk is out; this one marks
    // the walk at -1.
    let mut tx = pool.begin().await.unwrap();
    let main_rows = sqlx::query(MAIN_FOLD_BIDS_SQL)
        .bind("matic")
        .bind(since)
        .bind(owner.chain_id)
        .bind(chain_walk::INDEXER_NFT)
        .bind(None::<i64>)
        .execute(&mut *tx)
        .await
        .unwrap()
        .rows_affected();
    let main_bids = bids(&mut tx).await;
    tx.rollback().await.unwrap();
    assert_eq!(
        sales_index::fold(pool, Some(since), &owner).await.unwrap(),
        main_rows
    );
    assert_eq!(bids(&mut pool.acquire().await.unwrap()).await, main_bids);
    sqlx::query(
        "UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL \
         WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(pool)
    .await
    .unwrap();
    sale(
        pool,
        "matic",
        "bid_cancelled",
        C1,
        1,
        BOB,
        None,
        0x01,
        1_450,
        0,
    )
    .await;
    assert_eq!(
        fold_both(pool, &owner, Some(since)).await,
        2,
        "the cancellation and token 7's seller"
    );
    assert_eq!(seller(pool, C1, 7, CARL).await.as_deref(), Some(BOB));
    since = 1_450;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 0, "idle");

    // A repair writes an acceptance below the fold's cursor: the accepted
    // bid and the other open one created before it change.
    created(pool, C1, 8, DAVE, 0x09, 1_460).await;
    created(pool, C1, 8, EVE, 0x0a, 1_462).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 2);
    since = 1_500;
    sales_walk_to(pool, 1_500).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 0, "idle");
    sale(
        pool,
        "matic",
        "bid_accepted",
        C1,
        8,
        DAVE,
        Some(ALICE),
        0x09,
        1_465,
        0,
    )
    .await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 2);
    assert_eq!(status(pool, C1, 8, DAVE).await, "accepted");
    assert_eq!(status(pool, C1, 8, EVE).await, "invalidated");

    // This binary folds, the nft walk rewinds, an earlier binary folds and
    // reads the rewind, the walk writes a replacement transfer below this
    // fold's mark, and this binary folds again.
    transfer(pool, "matic", C1, 9, ZERO, ALICE, 1_520, 0).await;
    created(pool, C1, 9, BOB, 0x0b, 1_550).await;
    sales_walk_to(pool, 1_600).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 1);
    assert_eq!(seller(pool, C1, 9, BOB).await.as_deref(), Some(ALICE));
    since = 1_600;
    for sql in [
        "DELETE FROM shop.nft_event WHERE network = 'matic' AND block_number > 1500",
        "DELETE FROM shop.nft_contract WHERE network = 'matic' AND walked_from_block > 1500",
        "INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ('matic', 1500)",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    walk_to(pool, "matic", 1_500).await;
    assert_eq!(
        old_fold(pool, &owner, since).await,
        1,
        "the earlier binary unsets BOB's seller"
    );
    assert_eq!(seller(pool, C1, 9, BOB).await, None);
    transfer(pool, "matic", C1, 9, ZERO, CARL, 1_530, 0).await;
    walk_to(pool, "matic", 1_580).await;
    assert_eq!(fold_both(pool, &owner, Some(since)).await, 1);
    assert_eq!(seller(pool, C1, 9, BOB).await.as_deref(), Some(CARL));

    assert_eq!(fold_both(pool, &owner, Some(since)).await, 0, "idle");
    assert_eq!(
        fold_both(pool, &owner, None).await,
        0,
        "a full fold finds nothing to change"
    );
    assert_eq!(
        count(
            pool,
            "SELECT count(*) FROM shop.bid_seller_queue WHERE network = 'ethereum'"
        )
        .await,
        1,
        "Ethereum's queued token waits for Ethereum's fold"
    );
}

/// The triggers queue every write that can change a seller-less bid's
/// answer below the walk, from any writer, and nothing the forward walk
/// writes past it: a transfer at or below the walk's block (one statement of
/// several rows queues each token once), none past it or of another kind, a
/// backfill that completes or an owed contract deleted, none for a contract
/// that was never owed or is still owed.
#[tokio::test]
async fn the_triggers_queue_what_can_change_a_missing_seller() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    let queued = || async {
        sqlx::query_as::<_, (String, String)>(
            "SELECT contract_address, token_id::text FROM shop.bid_seller_queue ORDER BY 1, 2",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    };
    // No nft walk on the network: nothing to compare with, nothing queued.
    transfer(pool, "matic", C1, 1, ZERO, ALICE, 10, 0).await;
    assert_eq!(queued().await, vec![]);
    walk_to(pool, "matic", 1_000).await;
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, from_address, to_address) \
         VALUES ('matic', 20, 0, 0, 'transfer', $1, $1, 2, $2, $3), \
                ('matic', 21, 0, 0, 'transfer', $1, $1, 2, $3, $4), \
                ('matic', 1000, 0, 0, 'transfer', $1, $1, 3, $2, $3), \
                ('matic', 1001, 0, 0, 'transfer', $1, $1, 4, $2, $3)",
    )
    .bind(C1)
    .bind(ZERO)
    .bind(ALICE)
    .bind(BOB)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        queued().await,
        vec![
            (C1.to_string(), "2".to_string()),
            (C1.to_string(), "3".to_string())
        ],
        "at or below the walk, once per token and statement; the row past it is the forward walk's"
    );
    // A fold's mark above the walk (it read past a rewind): a transfer
    // between them queues.
    sqlx::query("INSERT INTO shop.bid_fold_mark (network, nft_indexed) VALUES ('matic', 1500)")
        .execute(pool)
        .await
        .unwrap();
    transfer(pool, "matic", C1, 5, ZERO, ALICE, 1_200, 0).await;
    transfer(pool, "matic", C1, 6, ZERO, ALICE, 1_600, 0).await;
    transfer(pool, "matic", C1, 2, ALICE, BOB, 30, 0).await;
    assert_eq!(
        queued().await,
        vec![
            (C1.to_string(), "2".to_string()),
            (C1.to_string(), "2".to_string()),
            (C1.to_string(), "3".to_string()),
            (C1.to_string(), "5".to_string()),
        ],
        "below the mark; past both, nothing; a token already queued gets a row of its own"
    );

    // Acceptances below the sales walk queue; the forward walk's do not.
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, chain_id, start_block, last_block, full_history) \
         VALUES ('sales', 'matic', 137, 1, 1000, true)",
    )
    .execute(pool)
    .await
    .unwrap();
    sale(
        pool,
        "matic",
        "bid_accepted",
        C1,
        2,
        BOB,
        Some(ALICE),
        0x01,
        900,
        0,
    )
    .await;
    sale(
        pool,
        "matic",
        "bid_accepted",
        C1,
        3,
        BOB,
        Some(ALICE),
        0x02,
        1_100,
        0,
    )
    .await;
    sale(pool, "matic", "bid_created", C1, 4, BOB, None, 0x03, 800, 0).await;
    let acceptances: Vec<(String, i64)> = sqlx::query_as(
        "SELECT token_id::text, block_number FROM shop.bid_acceptance_queue ORDER BY id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(acceptances, vec![("2".to_string(), 900)]);

    late_contract(pool, C2, 500, 100, None).await;
    late_contract(pool, C3, 500, 100, Some(200)).await;
    sqlx::query("INSERT INTO shop.nft_contract (network, contract_address, walked_from_block) VALUES ('matic', $1, 500)")
        .bind(EVE)
        .execute(pool)
        .await
        .unwrap();
    let contracts = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT contract_address FROM shop.bid_seller_recheck_contract ORDER BY 1",
        )
        .fetch_all(pool)
        .await
        .unwrap()
    };
    for sql in [
        "UPDATE shop.nft_contract SET backfilled_to_block = 300 WHERE backfill_from_block IS NOT NULL",
        "UPDATE shop.nft_contract SET refold_owed = true",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    assert_eq!(
        contracts().await,
        Vec::<String>::new(),
        "still owed, or never owed"
    );
    sqlx::query(
        "UPDATE shop.nft_contract SET backfilled_to_block = 499 WHERE contract_address = $1",
    )
    .bind(C2)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        contracts().await,
        vec![C2.to_string()],
        "the backfill completed"
    );
    sqlx::query("DELETE FROM shop.nft_contract WHERE network = 'matic'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        contracts().await,
        vec![C2.to_string(), C3.to_string()],
        "the owed contract a rewind deleted; the others were not owed"
    );
}

/// A writer still in flight when a fold drains a token or a contract
/// already queued keeps its own notification: the fold reads the state its
/// snapshot sees and deletes the rows it sees, and the next fold reads the
/// writer's change, as main's scan does.
#[tokio::test]
async fn a_change_queued_while_a_fold_drains_its_key_is_kept() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 1_000).await;
    // Token 1: a bid with no transfer before it; C2: owed a backfill.
    created(pool, C1, 1, BOB, 0x01, 500).await;
    late_contract(pool, C2, 500, 100, Some(200)).await;
    transfer(pool, "matic", C2, 4, ZERO, CARL, 300, 0).await;
    created(pool, C2, 4, DAVE, 0x02, 450).await;
    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    assert_eq!(fold_both(pool, &owner, None).await, 2);
    assert_eq!(seller(pool, C1, 1, BOB).await, None);
    assert_eq!(seller(pool, C2, 4, DAVE).await, None, "owed");

    // Each key queued once already, by an earlier writer.
    transfer(pool, "matic", C1, 1, BOB, EVE, 600, 0).await;
    sqlx::query("INSERT INTO shop.bid_seller_recheck_contract (network, contract_address) VALUES ('matic', $1)")
        .bind(C2)
        .execute(pool)
        .await
        .unwrap();
    // The writers: a transfer before BOB's bid, and C2's backfill done.
    let mut writer = pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, from_address, to_address) \
         VALUES ('matic', 400, 0, 4000, 'transfer', $1, $1, 1, $2, $3)",
    )
    .bind(C1)
    .bind(ZERO)
    .bind(ALICE)
    .execute(&mut *writer)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE shop.nft_contract SET backfilled_to_block = 499 WHERE contract_address = $1",
    )
    .bind(C2)
    .execute(&mut *writer)
    .await
    .unwrap();
    assert_eq!(
        fold_both(pool, &owner, Some(600)).await,
        0,
        "the fold sees neither change and drains the keys it sees"
    );
    writer.commit().await.unwrap();
    assert_eq!(fold_both(pool, &owner, Some(600)).await, 2);
    assert_eq!(seller(pool, C1, 1, BOB).await.as_deref(), Some(ALICE));
    assert_eq!(seller(pool, C2, 4, DAVE).await.as_deref(), Some(CARL));
}

/// The first fold of this schema takes over from an earlier binary's: an
/// acceptance a repair wrote before the queue existed, below the fold's
/// cursor, is read once, as main's scan reads it. Then a rewind another
/// binary's fold read, with the owner's transfer kept below the point:
/// the walk passing the bid again, with no new transfer, gives it back its
/// seller, as main's scan does.
#[tokio::test]
async fn the_handoff_and_a_rewind_another_fold_read_leave_no_bid_behind() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 1_000).await;
    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    sales_walk_to(pool, 1_000).await;
    transfer(pool, "matic", C1, 1, ZERO, ALICE, 100, 0).await;
    created(pool, C1, 1, DAVE, 0x01, 200).await;
    created(pool, C1, 1, EVE, 0x02, 210).await;
    created(pool, C1, 3, CARL, 0x0c, 150).await;
    // The last fold of an earlier binary, before this schema's objects.
    assert_eq!(old_fold(pool, &owner, -1).await, 3);
    assert_eq!(seller(pool, C1, 1, DAVE).await.as_deref(), Some(ALICE));
    // A repair writes an acceptance below the cursor before the queue
    // existed: nothing queued it, and no fold of this schema has run.
    sale(
        pool,
        "matic",
        "bid_accepted",
        C1,
        1,
        DAVE,
        Some(ALICE),
        0x01,
        300,
        0,
    )
    .await;
    // A repair writes the transfer before CARL's seller-less bid, too.
    transfer(pool, "matic", C1, 3, ZERO, BOB, 120, 0).await;
    for sql in [
        "DELETE FROM shop.bid_acceptance_queue",
        "DELETE FROM shop.bid_seller_queue",
        "DELETE FROM shop.bid_fold_mark",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    // The nft walk rewinds to 900 and walks back before this schema's first
    // fold: the rewind writes the mark's row, which no fold committed yet.
    walk_to(pool, "matic", 900).await;
    walk_to(pool, "matic", 1_000).await;
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 3, "the handoff");
    assert_eq!(seller(pool, C1, 3, CARL).await.as_deref(), Some(BOB));
    assert_eq!(status(pool, C1, 1, DAVE).await, "accepted");
    assert_eq!(status(pool, C1, 1, EVE).await, "invalidated");
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 0, "once");

    // BOB's bid on token 2 names the owner from a transfer at 1050.
    walk_to(pool, "matic", 2_000).await;
    transfer(pool, "matic", C1, 2, ZERO, CARL, 1_050, 0).await;
    created(pool, C1, 2, BOB, 0x03, 1_200).await;
    sales_walk_to(pool, 1_200).await;
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 1);
    assert_eq!(seller(pool, C1, 2, BOB).await.as_deref(), Some(CARL));
    // The nft walk rewinds to 1100, keeping the transfer; an earlier
    // binary's fold reads the rewind and unsets the seller (the bid is past
    // the walk); the walk then passes the bid with no new transfer.
    for sql in [
        "DELETE FROM shop.nft_event WHERE network = 'matic' AND block_number > 1100",
        "INSERT INTO shop.bid_seller_recheck (network, from_block) VALUES ('matic', 1100)",
    ] {
        sqlx::query(sql).execute(pool).await.unwrap();
    }
    walk_to(pool, "matic", 1_100).await;
    let (mark, rewinds): (i64, i64) = sqlx::query_as(
        "SELECT nft_indexed, rewinds FROM shop.bid_fold_mark WHERE network = 'matic'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!((mark, rewinds), (1_100, 2), "the rewind lowered the mark");
    assert_eq!(old_fold(pool, &owner, 1_200).await, 1);
    assert_eq!(seller(pool, C1, 2, BOB).await, None);
    walk_to(pool, "matic", 2_100).await;
    assert_eq!(fold_both(pool, &owner, Some(1_200)).await, 1);
    assert_eq!(seller(pool, C1, 2, BOB).await.as_deref(), Some(CARL));
    assert_eq!(fold_both(pool, &owner, Some(1_200)).await, 0, "idle");
}

/// A rewind that commits while a fold is under way, after the fold's
/// snapshot, keeps the mark it lowered: the fold, which read the walk before
/// the rewind, does not raise it back.
#[tokio::test]
async fn a_rewind_during_a_fold_keeps_the_mark_it_lowered() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 1_000).await;
    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    created(pool, C1, 1, BOB, 0x01, 200).await;
    assert_eq!(fold_both(pool, &owner, None).await, 1);
    walk_to(pool, "matic", 1_500).await;
    // The rewind holds the mark's row first, so the fold's write of the mark
    // waits until the rewind commits.
    let mut rewind = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM shop.bid_fold_mark WHERE network = 'matic' FOR UPDATE")
        .execute(&mut *rewind)
        .await
        .unwrap();
    let fold = tokio::spawn({
        let (pool, owner) = (pool.clone(), owner.clone());
        async move { sales_index::fold(&pool, Some(200), &owner).await }
    });
    let waiting = async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), waiting)
        .await
        .expect("the fold waits for the mark's row");
    sqlx::query(
        "UPDATE shop.chain_cursor SET last_block = 300 WHERE indexer = 'nft' AND network = 'matic'",
    )
    .execute(&mut *rewind)
    .await
    .unwrap();
    rewind.commit().await.unwrap();
    fold.await.unwrap().unwrap();
    let (mark, rewinds): (i64, i64) = sqlx::query_as(
        "SELECT nft_indexed, rewinds FROM shop.bid_fold_mark WHERE network = 'matic'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(
        (mark, rewinds),
        (300, 1),
        "the fold read 1500 before the rewind; the mark stays at 300"
    );
}

/// The nft walk leaving service at an unchanged height (diverged, then
/// recovered without a rewind) lowers the mark for every fold: a bid an
/// earlier binary's fold left without a seller while the walk was out is
/// revisited once the walk is back, as main's scan revisits it. Quarantine
/// and a change of chain lower it too.
#[tokio::test]
async fn the_walk_leaving_service_lowers_the_mark() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 1_000).await;
    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    sales_walk_to(pool, 1_000).await;
    transfer(pool, "matic", C1, 1, ZERO, ALICE, 900, 0).await;
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 0, "no bid yet");
    let mark = || async {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT nft_indexed, rewinds FROM shop.bid_fold_mark WHERE network = 'matic'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    };
    assert_eq!(mark().await, (1_000, 0));
    let set = async |sql: &str| {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE shop.chain_cursor SET {sql} WHERE indexer = 'nft' AND network = 'matic'"
        )))
        .execute(pool)
        .await
        .unwrap();
    };
    set("diverged_at = timezone('UTC', now())").await;
    assert_eq!(mark().await, (-1, 1), "out of service: the folds read -1");
    // An earlier binary's fold, while the walk is out: no seller for the
    // new bid. Then the walk recovers at the same height.
    created(pool, C1, 1, BOB, 0x01, 985).await;
    assert_eq!(old_fold(pool, &owner, 950).await, 1);
    assert_eq!(seller(pool, C1, 1, BOB).await, None);
    set("diverged_at = NULL").await;
    assert_eq!(mark().await, (-1, 1), "coming back changes nothing");
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 1);
    assert_eq!(seller(pool, C1, 1, BOB).await.as_deref(), Some(ALICE));
    assert_eq!(mark().await, (1_000, 1));
    // Quarantine and a change of chain lower it as well.
    set("quarantined_at = timezone('UTC', now()), quarantine_reason = 'test'").await;
    assert_eq!(mark().await, (-1, 2));
    set("quarantined_at = NULL, quarantine_reason = NULL").await;
    assert_eq!(fold_both(pool, &owner, Some(1_000)).await, 0);
    set("chain_id = 1").await;
    assert_eq!(mark().await, (-1, 3));
}

/// How [`explain_fold`] plans the fold's statement.
#[derive(Clone, Copy, Debug)]
enum FoldPlan {
    /// The custom plan for the bound parameters, the one the fold runs.
    Custom,
    /// A generic plan (`force_generic_plan` over a prepared statement).
    Generic,
    /// The custom plan without nested loops. The dev database's estimates
    /// planned a join of `touched` with the creations as a hash join, which
    /// this fixture's don't: a per-key probe must not depend on that choice.
    NoNestedLoop,
}

/// The fold's statement at `since` on Polygon in a transaction rolled back,
/// explained under `plan`.
async fn explain_fold(pool: &PgPool, since: i64, plan: FoldPlan) -> serde_json::Value {
    let mut tx = pool.begin().await.unwrap();
    if let FoldPlan::NoNestedLoop = plan {
        sqlx::raw_sql("SET LOCAL enable_nestloop = off")
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    let plan: serde_json::Value = if let FoldPlan::Generic = plan {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SET LOCAL plan_cache_mode = force_generic_plan; \
             PREPARE idle_fold(text, bigint, bigint, text, bigint) AS {}",
            sales_index::FOLD_BIDS_SQL
        )))
        .execute(&mut *tx)
        .await
        .unwrap();
        let plan = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) EXECUTE idle_fold('matic', {since}, 137, '{}', NULL)",
            chain_walk::INDEXER_NFT
        )))
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        // A prepared statement outlives the transaction on its connection.
        sqlx::raw_sql("DEALLOCATE idle_fold")
            .execute(&mut *tx)
            .await
            .unwrap();
        plan
    } else {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) {}",
            sales_index::FOLD_BIDS_SQL
        )))
        .bind("matic")
        .bind(since)
        .bind(137_i64)
        .bind(chain_walk::INDEXER_NFT)
        .bind(None::<i64>)
        .fetch_one(&mut *tx)
        .await
        .unwrap()
    };
    tx.rollback().await.unwrap();
    plan
}

/// Every node of `plan`.
fn plan_nodes(plan: &serde_json::Value) -> Vec<&serde_json::Value> {
    let mut nodes = vec![&plan[0]["Plan"]];
    let mut all = Vec::new();
    while let Some(node) = nodes.pop() {
        all.push(node);
        if let Some(children) = node["Plans"].as_array() {
            nodes.extend(children);
        }
    }
    all
}

/// An idle fold reads what its arms read, not the network's bid history:
/// 3,000 bids folded once, then the fold at the folded block under each
/// [`FoldPlan`]. A pass that touches five keys probes each key's creation
/// once.
#[tokio::test]
async fn an_idle_bid_fold_reads_a_bounded_number_of_buffers() {
    let Some(db) = ScratchDb::create().await else {
        return;
    };
    let pool = &db.pool;
    walk_to(pool, "matic", 10_000).await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.nft_event (network, block_number, log_index, block_time, kind, emitter, \
             contract_address, token_id, from_address, to_address) \
         SELECT 'matic', g, 0, g * 10, 'transfer', '{C1}', '{C1}', g, '{ZERO}', '{ALICE}' FROM generate_series(1, 3000) g; \
         INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, \
             token_id, bid_id, buyer, price, expires_at, tx_hash, fingerprint) \
         SELECT 'matic', 3000 + g, 0, (3000 + g) * 10, 'bid_created', '{BIDS}', '{C1}', g, \
                '0x' || lpad(to_hex(g), 64, '0'), '{BOB}', 7, 1700000000, '0x' || lpad(to_hex(g), 64, '0'), '0x' \
         FROM generate_series(1, 3000) g;"
    )))
    .execute(pool)
    .await
    .unwrap();
    let owner = chain_walk::test_owner(pool, &POLYGON_SALES, &IndexSettings::default()).await;
    assert_eq!(sales_index::fold(pool, None, &owner).await.unwrap(), 3000);
    sqlx::raw_sql("VACUUM ANALYZE shop.sale_event, shop.nft_bid, shop.nft_event")
        .execute(pool)
        .await
        .unwrap();
    let since = 6_000;
    let buffers = |plan: &serde_json::Value| -> u64 {
        let root = &plan[0]["Plan"];
        root["Shared Hit Blocks"].as_u64().unwrap() + root["Shared Read Blocks"].as_u64().unwrap()
    };
    // `created`'s reads of `sale_event`: the nodes filtering on `bid_created`.
    let creation_reads = |plan: &serde_json::Value| -> Vec<serde_json::Value> {
        let reads: Vec<serde_json::Value> = plan_nodes(plan)
            .into_iter()
            .filter(|n| {
                n["Relation Name"] == "sale_event"
                    && [&n["Filter"], &n["Index Cond"], &n["Recheck Cond"]]
                        .iter()
                        .any(|c| c.as_str().is_some_and(|c| c.contains("bid_created")))
            })
            .cloned()
            .collect();
        assert!(!reads.is_empty(), "{plan}");
        reads
    };
    // An idle pass touches no key, so under any plan it never reads a
    // creation, and no read of `sale_event` returns more than a few rows.
    // The custom plan reads a few buffers; the others' remaining arms follow
    // the planner's costs (on this small fixture a generic plan's `past` is
    // a sequential scan of `sale_event` that returns nothing).
    let plans = [FoldPlan::Custom, FoldPlan::Generic, FoldPlan::NoNestedLoop];
    for kind in plans {
        let plan = explain_fold(pool, since, kind).await;
        let read = buffers(&plan);
        eprintln!("idle bid fold ({kind:?}): {read} buffers");
        if let FoldPlan::Custom = kind {
            assert!(read <= 40, "{read} buffers on an idle fold");
        }
        for node in creation_reads(&plan) {
            assert_eq!(node["Actual Loops"], 0, "{kind:?}: {node}");
        }
        for node in plan_nodes(&plan) {
            if node["Relation Name"] == "sale_event" {
                let returned = node["Actual Rows"].as_f64().unwrap_or_default()
                    * node["Actual Loops"].as_f64().unwrap_or_default();
                assert!(returned <= 5.0, "{kind:?}: {node}");
            }
        }
    }
    // Five new bids past the fold: each touched key's creation is one probe.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.sale_event (network, block_number, log_index, block_time, kind, emitter, contract_address, \
             token_id, bid_id, buyer, price, expires_at, tx_hash, fingerprint) \
         SELECT 'matic', 7000 + g, 0, (7000 + g) * 10, 'bid_created', '{BIDS}', '{C1}', g, \
                '0x' || lpad(to_hex(10000 + g), 64, '0'), '{CARL}', 7, 1700000000, '0x' || lpad(to_hex(10000 + g), 64, '0'), '0x' \
         FROM generate_series(1, 5) g;"
    )))
    .execute(pool)
    .await
    .unwrap();
    for kind in plans {
        let plan = explain_fold(pool, since, kind).await;
        for node in creation_reads(&plan) {
            assert_eq!(
                node["Index Name"], "sale_event_bidder_idx",
                "{kind:?}: {node}"
            );
            assert_eq!(node["Actual Loops"], 5, "{kind:?}: {node}");
            // At most one row a probe (the figure is per loop).
            assert!(
                node["Actual Rows"].as_f64().unwrap() <= 1.0,
                "{kind:?}: {node}"
            );
        }
    }
    db.drop().await;
}
