//! Completing the verified archive in short, separately fenced transactions.
//! The public archive marker stays at the preceding window until the last
//! key commits. Its ordinary continuity and projection publication checks
//! therefore also protect readers running the preceding binary.

use std::time::{Duration, Instant};

use sqlx::{PgConnection, PgPool};

use super::chain_walk::Owner;

const PASS_BUDGET: Duration = Duration::from_secs(2);
const PAGE_BUDGET: Duration = Duration::from_millis(400);

/// Called under the cursor lock after the final window's logs were inserted.
/// An indexed upper bound freezes the work even as new bids arrive.
pub(super) async fn stage(
    conn: &mut PgConnection,
    position: i64,
    ceiling: i64,
    end_hash: &str,
) -> sqlx::Result<bool> {
    sqlx::query("DELETE FROM shop.ethereum_bid_refold")
        .execute(&mut *conn)
        .await?;
    let result = sqlx::query(
        "INSERT INTO shop.ethereum_bid_refold
            (worker, archive_position, archive_ceiling, end_hash, rewinds, rebuilds,
             upper_contract, upper_token, upper_bidder)
         SELECT 'ethereum_bid_history', $1, $2, $3, c.reorg_rewinds, c.rebuilds,
                e.contract_address, e.token_id, e.buyer
         FROM shop.chain_cursor c CROSS JOIN LATERAL (
            SELECT contract_address, token_id, buyer FROM shop.sale_event
            WHERE network='ethereum' AND kind <> 'mint'
            ORDER BY contract_address DESC, token_id DESC, buyer DESC LIMIT 1
         ) e WHERE c.network='ethereum' AND c.indexer='sales'",
    )
    .bind(position)
    .bind(ceiling)
    .bind(end_hash)
    .execute(conn)
    .await?;
    Ok(result.rows_affected() == 1)
}

const PAGE_FOLD: &str = concat!(
    include_str!("bid_fold_nft.sql"),
    "created AS (
        SELECT e.contract_address,e.token_id,e.buyer AS bidder,e.bid_id,e.price,
               e.expires_at,e.block_number,e.log_index,e.block_time,e.fingerprint
        FROM unnest($2::varchar[], $5::text[], $6::varchar[]) k(contract,token,bidder)
        CROSS JOIN LATERAL (
            SELECT e.* FROM shop.sale_event e WHERE e.network=$1 AND e.kind='bid_created'
              AND e.contract_address=k.contract AND e.token_id=k.token::numeric AND e.buyer=k.bidder
            ORDER BY e.block_number DESC,e.log_index DESC LIMIT 1
        ) e
    ) ",
    include_str!("bid_fold_rows.sql")
);

/// Lock the cursor before checking the marker. A forward window can commit
/// between pages; the next page must see its publication and current history.
async fn page(
    pool: &PgPool,
    owner: &Owner,
    started: &mut Option<(String, i64, i32)>,
    budget: Duration,
) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT set_config('statement_timeout',$1,true),
                        set_config('lock_timeout','15ms',true),
                        CASE WHEN current_setting('server_version_num')::int >= 170000
                             THEN set_config('transaction_timeout',$2,true) END",
    )
    .bind(format!("{}ms", budget.as_millis() * 9 / 10))
    .bind(format!("{}ms", budget.as_millis()))
    .execute(&mut *tx)
    .await?;
    owner.check(&mut tx).await?;
    let checkpoint = sqlx::query_as::<_, (String, i64, i32)>(
        "SELECT r.run_id::text,r.pages,r.page_size FROM shop.ethereum_bid_refold r
         JOIN shop.worker_progress p USING (worker,scope)
         JOIN shop.chain_cursor c ON c.indexer='sales' AND c.network='ethereum'
          AND c.last_block=c.folded_block AND c.chain_id=1 AND c.diverged_at IS NULL
          AND p.key_ceiling=ARRAY[c.last_block::text,coalesce(c.last_block_hash,'')]
          AND p.key_position[2]=c.reorg_rewinds::text
         WHERE r.rewinds=c.reorg_rewinds AND r.rebuilds=c.rebuilds
           AND p.position=r.archive_position AND p.ceiling=r.archive_ceiling
         FOR UPDATE OF p,r",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, pages, size)) = checkpoint else {
        return Ok(false);
    };
    *started = Some((id, pages, size));
    let keys = sqlx::query_as::<_, (String, String, String)>(
        "SELECT k.contract_address,k.token_id::text,k.buyer FROM shop.ethereum_bid_refold r
         CROSS JOIN LATERAL (
           SELECT DISTINCT e.contract_address,e.token_id,e.buyer FROM shop.sale_event e
           WHERE e.network='ethereum' AND e.kind <> 'mint'
             AND (e.contract_address,e.token_id,e.buyer) > (r.last_contract,r.last_token,r.last_bidder)
             AND (e.contract_address,e.token_id,e.buyer) <= (r.upper_contract,r.upper_token,r.upper_bidder)
           ORDER BY e.contract_address,e.token_id,e.buyer LIMIT $1
         ) k ORDER BY k.contract_address,k.token_id,k.buyer",
    )
    .bind(size + 1)
    .fetch_all(&mut *tx)
    .await?;
    let limit = usize::try_from(size)?;
    let more = keys.len() > limit;
    let page = &keys[..keys.len().min(limit)];
    if !page.is_empty() {
        let contracts: Vec<_> = page.iter().map(|k| k.0.as_str()).collect();
        let tokens: Vec<_> = page.iter().map(|k| k.1.as_str()).collect();
        let bidders: Vec<_> = page.iter().map(|k| k.2.as_str()).collect();
        sqlx::query(PAGE_FOLD)
            .bind("ethereum")
            .bind(contracts)
            .bind(owner.chain_id)
            .bind("nft")
            .bind(tokens)
            .bind(bidders)
            .execute(&mut *tx)
            .await?;
    }
    if more {
        let (contract, token, bidder) = &page[page.len() - 1];
        sqlx::query(
            "UPDATE shop.ethereum_bid_refold SET last_contract=$1,last_token=$2::text::numeric,
                     last_bidder=$3,pages=pages+1",
        )
        .bind(contract)
        .bind(token)
        .bind(bidder)
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE shop.worker_progress p SET position=p.ceiling,key_position[1]=r.end_hash
                     FROM shop.ethereum_bid_refold r WHERE p.worker=r.worker AND p.scope=r.scope",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM shop.ethereum_bid_refold")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(more)
}

/// Give the supervisor its slot back when the pass budget runs out. Each
/// commit releases the cursor, including between two pages in this call.
pub(super) async fn run(pool: &PgPool, owner: &Owner) -> anyhow::Result<()> {
    run_with_budget(pool, owner, PASS_BUDGET, PAGE_BUDGET).await
}

pub(super) async fn run_with_budget(
    pool: &PgPool,
    owner: &Owner,
    pass_budget: Duration,
    page_budget: Duration,
) -> anyhow::Result<()> {
    let until = Instant::now() + pass_budget;
    while until.saturating_duration_since(Instant::now())
        >= page_budget + Duration::from_millis(100)
    {
        let mut started = None;
        let result =
            tokio::time::timeout(page_budget, page(pool, owner, &mut started, page_budget))
                .await
                .map_err(anyhow::Error::from)
                .and_then(std::convert::identity);
        let error = match result {
            Ok(true) => continue,
            Ok(false) => break,
            Err(error) => error,
        };
        let code = error
            .downcast_ref::<sqlx::Error>()
            .and_then(sqlx::Error::as_database_error)
            .and_then(|e| e.code());
        if code.as_deref() == Some("55P03") {
            break;
        }
        if !error.is::<tokio::time::error::Elapsed>()
            && !matches!(code.as_deref(), Some("57014" | "25P04"))
        {
            return Err(error);
        }
        let Some((id, pages, size)) = started else {
            break;
        };
        if size == 1 {
            super::sale_history::REPAIR_FAILURES
                .handle([owner.indexer, owner.net.db_name()])
                .increment(1);
            return Err(error.context("single-key Ethereum bid refold timed out"));
        }
        // A timeout may race COMMIT or a successor worker. Change only the
        // checkpoint that timed out and never move the resume key here.
        // An abandoned SQL statement can still own the cursor for the rest
        // of its server timeout. Queue behind it. If this pass ends first,
        // the next pass starts with a full recovery window at the same key.
        let recovery = until
            .saturating_duration_since(Instant::now())
            .min(page_budget + Duration::from_millis(100));
        let resize = async {
            let mut tx = pool.begin().await?;
            sqlx::query(
                "SELECT set_config('statement_timeout',$1,true),
                                set_config('lock_timeout',$1,true)",
            )
            .bind(format!("{}ms", recovery.as_millis().max(1)))
            .execute(&mut *tx)
            .await?;
            owner.check(&mut tx).await?;
            sqlx::query(
                "UPDATE shop.ethereum_bid_refold SET page_size=$4
                 WHERE run_id=$1::text::uuid AND pages=$2 AND page_size=$3",
            )
            .bind(id)
            .bind(pages)
            .bind(size)
            .bind(size / 2)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            anyhow::Ok(())
        };
        match tokio::time::timeout(recovery, resize).await {
            Err(_) => break,
            Ok(Err(e))
                if e.downcast_ref::<sqlx::Error>()
                    .and_then(sqlx::Error::as_database_error)
                    .and_then(|db| db.code())
                    .is_some_and(|code| matches!(code.as_ref(), "55P03" | "57014")) =>
            {
                break;
            }
            Ok(result) => result?,
        }
    }
    Ok(())
}
