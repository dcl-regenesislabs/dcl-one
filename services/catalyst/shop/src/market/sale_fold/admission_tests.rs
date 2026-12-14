//! The admission's backfill and store-coverage reads, and the pass's
//! backfill tuple, against the statements they replace: the full join of the
//! late collections with the covered ones, and the scan of every unchecked
//! store line. The kept state (`shop.sale_backfill_state`,
//! `shop.sale_backfill_change`, `shop.store_sale_issue_owed`) must answer as
//! they do after every write.
use sqlx::PgPool;

/// The backfill comparison the admission and the pass ran before the kept
/// state: the late count, the earliest changed block, the changed keys and
/// whether one is owed.
fn old_backfill_sql() -> String {
    format!(
        "WITH current AS (SELECT contract_address,backfill_from_block,refold_owed OR ({}) AS owed
             FROM shop.nft_contract WHERE network=$1 AND backfill_from_block IS NOT NULL),
         saved AS (SELECT contract_address,backfill_from_block FROM shop.sale_covered_collection WHERE network=$1),
         compared AS (SELECT contract_address,c.backfill_from_block AS new,s.backfill_from_block AS old,c.owed
             FROM current c FULL JOIN saved s USING(contract_address))
         SELECT count(new),min(least(new,old)) FILTER (WHERE new IS DISTINCT FROM old),
             coalesce(array_agg(contract_address||'/'||coalesce(new::text,'-')||'/'||coalesce(old::text,'-') ORDER BY contract_address)
                      FILTER (WHERE new IS DISTINCT FROM old),'{{}}'::text[]),coalesce(bool_or(owed),false)
         FROM compared",
        super::super::nft_index::BACKFILL_PENDING_SQL
    )
}

/// The store coverage before the kept issuers: every unchecked line through
/// the cutoff, each tested against the catalogue and the factory log.
const OLD_STORE_SQL: &str = "WITH pending AS (
    SELECT l.block_number,
        EXISTS(SELECT FROM shop.collections c WHERE c.network='matic' AND c.chain_id=137
               AND c.contract_address=l.contract_address AND c.created_at<=l.block_time)
        OR EXISTS(SELECT FROM shop.collection_event e WHERE e.network='matic' AND e.kind='proxy_created'
                  AND e.contract_address=l.contract_address AND e.block_number<=l.block_number) AS listed
    FROM shop.store_sale_line l
    WHERE l.block_number <= $1 AND l.issue_log IS NULL AND NOT l.issue_checked
), proof AS (
    SELECT coalesce((SELECT sale_verified_through FROM shop.chain_cursor
        WHERE indexer='collections' AND network='matic' AND chain_id=137 AND full_history
          AND sale_input_version=$2),-1) AS through
)
SELECT coalesce(bool_or(listed),false),
       min(block_number) FILTER (WHERE block_number>through),
       max(block_number) FILTER (WHERE block_number>through)
FROM pending CROSS JOIN proof";

type OldBackfill = (i64, Option<i64>, Vec<String>, bool);
type Store = (bool, Option<i64>, Option<i64>);

/// Both networks' backfill reads and the store coverage at `cutoffs`, old
/// and new, asserted equal. The admission form answers the old statement's
/// count, whether it found a change, and whether one is owed; the pass's
/// tuple answers all four.
async fn compare(pool: &PgPool, step: &str, cutoffs: &[i64]) -> Vec<OldBackfill> {
    let mut olds = Vec::new();
    for network in ["ethereum", "matic"] {
        let old: OldBackfill = sqlx::query_as(sqlx::AssertSqlSafe(old_backfill_sql()))
            .bind(network)
            .fetch_one(pool)
            .await
            .unwrap();
        let (late, owed, first, changes): (Option<i64>, bool, Option<i64>, Vec<String>) =
            sqlx::query_as(sqlx::AssertSqlSafe(super::pass_backfill_sql()))
                .bind(network)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            (late, first, changes, owed),
            (Some(old.0), old.1, old.2.clone(), old.3),
            "{step}: the pass's tuple on {network}"
        );
        let admission: (Option<i64>, bool, bool) =
            sqlx::query_as(sqlx::AssertSqlSafe(super::admission_backfill_sql()))
                .bind(network)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            admission,
            (Some(old.0), !old.2.is_empty(), old.3),
            "{step}: the admission on {network}"
        );
        olds.push(old);
    }
    for &cutoff in cutoffs {
        let old: Store = sqlx::query_as(OLD_STORE_SQL)
            .bind(cutoff)
            .bind(super::sale_history::VERSION)
            .fetch_one(pool)
            .await
            .unwrap();
        let new: Store = sqlx::query_as(include_str!("store_coverage.sql"))
            .bind(cutoff)
            .bind(super::sale_history::VERSION)
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(new, old, "{step}: the store coverage at {cutoff}");
    }
    olds
}

async fn run(pool: &PgPool, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
        .unwrap();
}

/// `sql`, unless it breaks a unique key the random walk does not track.
async fn run_unless_duplicate(pool: &PgPool, sql: &str) {
    if let Err(e) = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(pool)
        .await
    {
        let code = e.as_database_error().and_then(|d| d.code());
        assert_eq!(code.as_deref(), Some("23505"), "{sql}: {e}");
    }
}

fn address(n: u64) -> String {
    format!("0x{n:040x}")
}

fn collection(network: &str, address: &str, chain: i64, created_at: i64) -> String {
    format!(
        "INSERT INTO shop.collections (network, contract_address, chain_id, name, creator, owner, urn, is_completed, \
             is_approved, is_editable, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('{network}', '{address}', {chain}, 'c', '{address}', '{address}', 'urn:{address}', true, true, false, \
             {created_at}, 0, 0, timezone('UTC', now())) ON CONFLICT DO NOTHING"
    )
}

fn line(
    block: i64,
    bought: i64,
    time: i64,
    ordinal: i64,
    issuer: &str,
    issue: Option<i64>,
) -> String {
    let issue = issue.map_or("NULL".to_string(), |i| i.to_string());
    format!(
        "INSERT INTO shop.store_sale_line (block_number, bought_log, block_time, ordinal, tx_hash, contract_address, \
             item_id, beneficiary, price, issue_log) \
         VALUES ({block}, {bought}, {time}, {ordinal}, '0x' || lpad(to_hex({block} * 10 + {bought}), 64, '0'), '{issuer}', 1, \
             '0x00000000000000000000000000000000000000b0', 5, {issue}) \
         ON CONFLICT (block_number, bought_log, ordinal) DO UPDATE SET issue_log = EXCLUDED.issue_log \
         WHERE store_sale_line.issue_log IS NULL AND EXCLUDED.issue_log IS NOT NULL"
    )
}

/// The factory proof the store coverage reads its range above.
async fn proof(pool: &PgPool, through: i64) {
    sqlx::query(
        "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, full_history, chain_id, \
             sale_input_version, sale_verified_through) \
         VALUES ('collections', 'matic', 1, 1, true, 137, $1, $2) \
         ON CONFLICT (indexer, network) DO UPDATE SET sale_verified_through = EXCLUDED.sale_verified_through",
    )
    .bind(super::sale_history::VERSION)
    .bind(through)
    .execute(pool)
    .await
    .unwrap();
}

/// A deterministic xorshift, so a failing step can be replayed.
struct Walk(u64);

impl Walk {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn small(&mut self, n: u64) -> i64 {
        i64::try_from(self.below(n)).unwrap()
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

const CUTOFFS: [i64; 7] = [-1, 0, 30, 60, 90, 119, 200];

/// Random writes of every kind the triggers keep, on both networks, each
/// followed by the old and new reads. Among them: watch inserts, deletes and
/// moves of address and network; backfill changes, progress and refolds;
/// covered upserts, deletes and the pass's rewrite; catalogue inserts,
/// deletes and changes of creation time, chain and name; factory creations,
/// rewinds, moves and other event kinds; store lines with and without their
/// Issue, Issue fills, checks and rewinds; moves of the factory proof.
#[tokio::test]
async fn the_kept_state_answers_as_the_old_statements_through_random_writes() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    proof(&pool, 50).await;
    let mut walk = Walk(0x9e37_79b9_7f4a_7c15);
    let mut seen = [0usize; 4];
    for step in 0..2_000 {
        let net = if walk.chance(50) { "matic" } else { "ethereum" };
        let a = address(1 + walk.below(10));
        let b = address(1 + walk.below(10));
        let blk = walk.small(120);
        let op = walk.below(24);
        let sql = match op {
            0 => {
                let from = if walk.chance(60) {
                    walk.below(90).to_string()
                } else {
                    "NULL".into()
                };
                format!(
                    "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block) \
                     VALUES ('{net}', '{a}', 100, {from}) ON CONFLICT DO NOTHING"
                )
            }
            1 => format!(
                "DELETE FROM shop.nft_contract WHERE network = '{net}' AND contract_address = '{a}'"
            ),
            2 => {
                let from = if walk.chance(70) {
                    walk.below(90).to_string()
                } else {
                    "NULL".into()
                };
                format!(
                    "UPDATE shop.nft_contract SET backfill_from_block = {from}, backfilled_to_block = NULL \
                     WHERE network = '{net}' AND contract_address = '{a}'"
                )
            }
            3 => format!(
                "UPDATE shop.nft_contract SET backfilled_to_block = walked_from_block - {} \
                 WHERE network = '{net}' AND contract_address = '{a}' AND backfill_from_block IS NOT NULL",
                1 + walk.below(2)
            ),
            4 => format!(
                "UPDATE shop.nft_contract SET refold_owed = NOT refold_owed WHERE network = '{net}' AND contract_address = '{a}'"
            ),
            5 => format!(
                "UPDATE shop.nft_contract SET contract_address = '{b}' WHERE network = '{net}' AND contract_address = '{a}' \
                 AND NOT EXISTS (SELECT 1 FROM shop.nft_contract WHERE network = '{net}' AND contract_address = '{b}')"
            ),
            6 => format!(
                "UPDATE shop.nft_contract SET network = CASE network WHEN 'matic' THEN 'ethereum' ELSE 'matic' END \
                 WHERE contract_address = '{a}' AND NOT EXISTS \
                 (SELECT 1 FROM shop.nft_contract x WHERE x.contract_address = '{a}' AND x.network <> nft_contract.network)"
            ),
            7 => format!(
                "INSERT INTO shop.sale_covered_collection VALUES ('{net}', '{a}', {}) \
                 ON CONFLICT (network, contract_address) DO UPDATE SET backfill_from_block = EXCLUDED.backfill_from_block",
                walk.below(90)
            ),
            8 => format!(
                "DELETE FROM shop.sale_covered_collection WHERE network = '{net}' AND contract_address = '{a}'"
            ),
            // The pass's rewrite of the covered rows, its two statements.
            9 => format!(
                "DELETE FROM shop.sale_covered_collection s WHERE network = '{net}' AND NOT EXISTS \
                   (SELECT FROM shop.nft_contract c WHERE c.network = s.network AND c.contract_address = s.contract_address \
                    AND c.backfill_from_block IS NOT NULL); \
                 INSERT INTO shop.sale_covered_collection AS s (network, contract_address, backfill_from_block) \
                   SELECT network, contract_address, backfill_from_block FROM shop.nft_contract \
                   WHERE network = '{net}' AND backfill_from_block IS NOT NULL \
                   ON CONFLICT (network, contract_address) DO UPDATE SET backfill_from_block = excluded.backfill_from_block \
                   WHERE s.backfill_from_block <> excluded.backfill_from_block"
            ),
            10 if walk.chance(10) => "DELETE FROM shop.sale_covered_collection".into(),
            11 => collection(
                net,
                &a,
                if walk.chance(85) { 137 } else { 80002 },
                walk.small(1_200),
            ),
            12 => format!(
                "DELETE FROM shop.collections WHERE network = '{net}' AND contract_address = '{a}'"
            ),
            13 => format!(
                "UPDATE shop.collections SET created_at = {} WHERE network = '{net}' AND contract_address = '{a}'",
                walk.below(1_200)
            ),
            14 => format!(
                "UPDATE shop.collections SET chain_id = CASE chain_id WHEN 137 THEN 80002 ELSE 137 END \
                 WHERE contract_address = '{a}'"
            ),
            15 => "UPDATE shop.collections SET name = md5(random()::text) WHERE network = 'matic'"
                .into(),
            16 => {
                let kinds = [
                    "proxy_created",
                    "proxy_created",
                    "proxy_created",
                    "issue",
                    "add_item",
                ];
                format!(
                    "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, contract_address) \
                     VALUES ('{net}', {blk}, {}, {}, '{}', '{a}') ON CONFLICT DO NOTHING",
                    walk.below(3),
                    blk * 10,
                    kinds[usize::try_from(walk.below(5)).unwrap()]
                )
            }
            17 if walk.chance(50) => format!(
                "DELETE FROM shop.collection_event WHERE network = '{net}' AND block_number > {}",
                blk + 40
            ),
            17 => format!(
                "DELETE FROM shop.collection_event WHERE contract_address = '{a}' AND kind = 'proxy_created'"
            ),
            18 => {
                let k = walk.small(31) - 15;
                format!(
                    "UPDATE shop.collection_event SET block_number = block_number + ({k}) \
                     WHERE network = '{net}' AND contract_address = '{a}' AND NOT EXISTS \
                     (SELECT 1 FROM shop.collection_event x WHERE x.network = '{net}' \
                      AND x.block_number = collection_event.block_number + ({k}) AND x.log_index = collection_event.log_index)"
                )
            }
            19 => {
                let bought = 5 + walk.small(3);
                let time = blk * 10 + walk.small(10);
                let issue = walk.chance(30).then_some(1 + walk.small(3));
                line(blk, bought, time, walk.small(2), &a, issue)
            }
            20 => format!(
                "UPDATE shop.store_sale_line SET issue_checked = true \
                 WHERE contract_address = '{a}' AND issue_log IS NULL AND block_number % 2 = {}",
                walk.below(2)
            ),
            21 => format!(
                "DELETE FROM shop.store_sale_line WHERE block_number > {}",
                blk + 30
            ),
            22 => {
                proof(&pool, blk).await;
                continue;
            }
            23 if walk.chance(15) => "DELETE FROM shop.collection_event".into(),
            23 if walk.chance(5) => "DELETE FROM shop.store_sale_line".into(),
            _ => continue,
        };
        run_unless_duplicate(&pool, &sql).await;
        let olds = compare(&pool, &format!("step {step} ({sql})"), &CUTOFFS).await;
        let owed: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM shop.store_sale_issue_owed)")
                .fetch_one(&pool)
                .await
                .unwrap();
        seen[0] += usize::from(owed);
        seen[1] += usize::from(olds.iter().any(|o| !o.2.is_empty()));
        seen[2] += usize::from(olds.iter().any(|o| o.3));
        seen[3] += usize::from(olds.iter().any(|o| o.0 > 0));
    }
    // The walk reached each state the reads distinguish.
    assert!(seen.iter().all(|&n| n > 100), "{seen:?}");
}

/// Directed cases the random walk reaches rarely: a factory creation moved
/// across a line, or changed to and from a creation; a line moved to another
/// issuer; a covered row and a watch swapped so the late count stays equal.
#[tokio::test]
async fn directed_cases_answer_as_the_old_statements() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    proof(&pool, -1).await;
    let (x, y) = (address(0xdd), address(0xee));
    let at = [-1, 49, 50, 200];
    run(&pool, &line(50, 5, 500, 0, &x, None)).await;
    compare(&pool, "an unlisted line", &at).await;
    run(
        &pool,
        &format!(
            "INSERT INTO shop.collection_event (network, block_number, log_index, block_time, kind, contract_address) \
             VALUES ('matic', 60, 0, 600, 'proxy_created', '{x}')"
        ),
    )
    .await;
    compare(&pool, "a creation after the line", &at).await;
    run(
        &pool,
        &format!(
            "UPDATE shop.collection_event SET block_number = 40 WHERE contract_address = '{x}'"
        ),
    )
    .await;
    let owed = |pool: PgPool| async move {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT contract_address::text, first_block FROM shop.store_sale_issue_owed ORDER BY 1",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    compare(&pool, "the creation moved before the line", &at).await;
    assert_eq!(owed(pool.clone()).await, vec![(x.clone(), 50)]);
    run(
        &pool,
        &format!("UPDATE shop.collection_event SET kind = 'issue' WHERE contract_address = '{x}'"),
    )
    .await;
    compare(&pool, "the creation became another kind", &at).await;
    assert!(owed(pool.clone()).await.is_empty());
    run(
        &pool,
        &format!(
            "UPDATE shop.collection_event SET kind = 'proxy_created' WHERE contract_address = '{x}'"
        ),
    )
    .await;
    compare(&pool, "and a creation again", &at).await;
    // The line moves to an issuer with no listing: x owes nothing.
    run(
        &pool,
        &format!("UPDATE shop.store_sale_line SET contract_address = '{y}'"),
    )
    .await;
    compare(&pool, "the line moved to another issuer", &at).await;
    assert!(owed(pool.clone()).await.is_empty());
    // A catalogue row lists y from its time; a second line of y is earlier.
    run(&pool, &collection("matic", &y, 137, 450)).await;
    run(&pool, &line(45, 5, 450, 0, &y, None)).await;
    compare(&pool, "y listed by the catalogue", &at).await;
    assert_eq!(owed(pool.clone()).await, vec![(y.clone(), 45)]);
    run(
        &pool,
        &format!("UPDATE shop.collections SET created_at = 480 WHERE contract_address = '{y}'"),
    )
    .await;
    compare(&pool, "y's creation time moved past its first line", &at).await;
    assert_eq!(owed(pool.clone()).await, vec![(y.clone(), 50)]);
    // The late collections: covered as current, then one watch's backfill
    // replaced by another's, the count unchanged.
    let (w1, w2) = (address(0x71), address(0x72));
    run(
        &pool,
        &format!(
            "INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block, backfilled_to_block) \
             VALUES ('matic', '{w1}', 100, 5, 99); \
             INSERT INTO shop.sale_covered_collection VALUES ('matic', '{w1}', 5)"
        ),
    )
    .await;
    let before = compare(&pool, "one late collection, covered", &at).await;
    assert_eq!((before[1].0, before[1].2.len()), (1, 0));
    run(
        &pool,
        &format!(
            "BEGIN; DELETE FROM shop.nft_contract WHERE contract_address = '{w1}'; \
             INSERT INTO shop.nft_contract (network, contract_address, walked_from_block, backfill_from_block, backfilled_to_block) \
             VALUES ('matic', '{w2}', 100, 7, 99); COMMIT"
        ),
    )
    .await;
    let after = compare(&pool, "the late collection replaced, the count equal", &at).await;
    assert_eq!(after[1].0, 1);
    assert_eq!(
        after[1].2,
        vec![format!("{w1}/-/5"), format!("{w2}/7/-")],
        "the pass sees both keys change"
    );
}

/// A network without its state row withholds: the admission's count is
/// NULL, never the 0 Ethereum's publication records.
#[tokio::test]
async fn a_missing_state_row_withholds() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    for network in ["ethereum", "matic"] {
        let (late, _, _): (Option<i64>, bool, bool) =
            sqlx::query_as(sqlx::AssertSqlSafe(super::admission_backfill_sql()))
                .bind(network)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(late, Some(0), "{network}: seeded");
    }
    run(
        &pool,
        "DELETE FROM shop.sale_backfill_state WHERE network = 'ethereum'",
    )
    .await;
    let (late, _, _): (Option<i64>, bool, bool) =
        sqlx::query_as(sqlx::AssertSqlSafe(super::admission_backfill_sql()))
            .bind("ethereum")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(late, None);
    let (late, ..): (Option<i64>, bool, Option<i64>, Vec<String>) =
        sqlx::query_as(sqlx::AssertSqlSafe(super::pass_backfill_sql()))
            .bind("ethereum")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(late, None);
}

/// The admission's owed probe is served by `nft_contract_backfill_owed_idx`:
/// its predicate and `BACKFILL_PENDING_SQL` stay one text.
#[tokio::test]
async fn the_owed_probe_uses_its_partial_index() {
    let Some(pool) = crate::db::scratch::isolated_pool(1).await else {
        return;
    };
    let mut c = pool.acquire().await.unwrap();
    run_on(&mut c, "SET enable_seqscan = off").await;
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "EXPLAIN SELECT {}",
        super::backfill_owed_sql().replace("$1", "'matic'")
    )))
    .fetch_all(&mut *c)
    .await
    .unwrap();
    assert!(
        plan.iter()
            .any(|l| l.contains("nft_contract_backfill_owed_idx")),
        "{plan:#?}"
    );
}

async fn run_on(c: &mut sqlx::PgConnection, sql: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
        .execute(c)
        .await
        .unwrap();
}

/// A claim that meets another holder fails with lock_not_available and a
/// message the job loops recognise (`chain_walk::admission_fence_held`), so
/// they retry at the next pass without counting a failure; any other
/// lock_not_available is a failure as before.
#[tokio::test]
async fn a_held_admission_fence_is_recognised() {
    let Some(pool) = crate::db::scratch::isolated_pool(2).await else {
        return;
    };
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT shop.claim_store_sale_issue_fence()")
        .execute(&mut *holder)
        .await
        .unwrap();
    let held = sqlx::raw_sql(sqlx::AssertSqlSafe(line(
        70,
        5,
        700,
        0,
        &address(0xab),
        None,
    )))
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(
        super::super::chain_walk::admission_fence_held(&anyhow::Error::new(held).context("a pass")),
        "the store fence"
    );
    let other = sqlx::query("SELECT 1 FROM shop.store_sale_issue_fence FOR UPDATE NOWAIT")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        other.as_database_error().and_then(|d| d.code()).as_deref(),
        Some("55P03")
    );
    assert!(!super::super::chain_walk::admission_fence_held(
        &anyhow::Error::new(other)
    ));
    // The same words and code, without the fence's table, are not the fence.
    let words = sqlx::raw_sql(
        "DO $$ BEGIN RAISE EXCEPTION 'a row is held by another writer' USING ERRCODE = 'lock_not_available'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(!super::super::chain_walk::admission_fence_held(
        &anyhow::Error::new(words)
    ));
    holder.commit().await.unwrap();
}
