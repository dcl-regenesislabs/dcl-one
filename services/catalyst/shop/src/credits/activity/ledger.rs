use super::{Event, FRESH, Settings, admit, alerts};
use anyhow::Result;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

// Only absence of all live evidence permits an initial owner. Callers
// hold the shared (claim) or exclusive (activation) installation fence.
pub(in super::super) async fn missing_epoch(conn: &mut sqlx::PgConnection) -> sqlx::Result<bool> {
    sqlx::query(
        "LOCK TABLE credits.shop_activity_input,credits.shop_activity,credits.shop_activity_proof
        IN ACCESS SHARE MODE NOWAIT",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM credits.shop_activity_progress
        WHERE live AND source='epoch' AND position<>0) AND (
        EXISTS(SELECT FROM credits.shop_activity_progress WHERE live)
        OR EXISTS(SELECT FROM credits.shop_activity_input WHERE live)
        OR EXISTS(SELECT FROM credits.shop_activity WHERE live)
        OR EXISTS(SELECT FROM credits.shop_activity_proof WHERE live))",
    )
    .fetch_one(conn)
    .await
}

pub(super) async fn start(pool: &PgPool, live: bool, at: i64, activation: i64) -> Result<i64> {
    // An ordinary tick only reads the activation. Handoffs recheck under
    // the exclusive lock below, and each writer still fences its epoch.
    if (!live || (activation > 0 && activation <= at))
        && let Some(started) = sqlx::query_scalar(
            "SELECT s.position FROM credits.shop_activity_progress s
            JOIN credits.shop_activity_progress e ON e.live=s.live AND e.source='epoch'
            WHERE s.live=$1 AND s.source='start' AND e.position=$2",
        )
        .bind(live)
        .bind(activation)
        .fetch_optional(pool)
        .await?
    {
        return Ok(started);
    }
    let mut tx = pool.begin().await?;
    if live {
        // The first legacy claim and handoff can race before there is
        // an epoch row to lock. Pair with claim_epoch's shared lock.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('shop-alert-activation',0))")
            .execute(&mut *tx)
            .await?;
        if missing_epoch(&mut tx).await? {
            tx.rollback().await?;
            anyhow::bail!("missing Shop activation for existing live state");
        }
    }
    sqlx::query(
        "INSERT INTO credits.shop_activity_progress(live,source,position)
        VALUES ($1,'start',$2),($1,'send',0),($1,'epoch',0) ON CONFLICT DO NOTHING",
    )
    .bind(live)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    if live {
        let epoch:i64=sqlx::query_scalar("SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch' FOR UPDATE")
            .fetch_one(&mut *tx).await?;
        // The next legacy claim can run on a different connection and
        // tries the fence without waiting. Release it before returning.
        if activation < epoch
            || activation > at
            || activation <= 0
            || (epoch < 0 && activation <= -epoch)
        {
            tx.rollback().await?;
            anyhow::bail!("invalid activity activation");
        }
        if activation > epoch {
            if activation < at - FRESH {
                tx.rollback().await?;
                anyhow::bail!("stale activation for new Shop handoff");
            }
            // A change of activation cannot silently retire an outstanding
            // financial decision, including one made before card admission.
            if epoch > 0 && sqlx::query_scalar::<_,bool>(
                "SELECT EXISTS(SELECT FROM credits.shop_activity WHERE live AND epoch=$1
                 AND state IN ('pending','reserved') AND kind NOT IN ('collection','daily_summary')
                 AND (kind<>'sale' OR data?'funding' OR data->>'method' IN ('Credits','Credits + MANA')))
                 OR EXISTS(SELECT FROM credits.alerts a
                 LEFT JOIN credits.shop_activity_input i ON i.live AND i.alert_id=a.id
                 WHERE a.kind IN ('pack_credited','pack_reversed','purchase_settled','dispute_won','repeated_expiry','daily_summary')
                   AND ((a.kind IN ('purchase_settled','dispute_won') AND a.status='pending')
                     OR (i.epoch=$1 AND i.activity_owned AND NOT i.delivered AND NOT i.processed)))")
                .bind(epoch).fetch_one(&mut *tx).await? {
                tx.rollback().await?;
                anyhow::bail!("drain outstanding Shop financial work or return it to the webhook before reactivation");
            }
            // Old writers must be drained before a handoff. A claim can
            // outlive the HTTP response, even between two per-row finishes
            // of a grouped purchase. Never infer non-delivery from a lease.
            let unsafe_overlap:bool=sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM credits.alerts WHERE status='pending' AND attempts>0
                    AND kind IN ('pack_credited','pack_reversed','repeated_expiry'))
                OR EXISTS(SELECT FROM credits.alerts WHERE created_at>=to_timestamp($1::bigint) AT TIME ZONE 'UTC'
                AND kind IN ('pack_credited','pack_reversed','purchase_settled','dispute_won','repeated_expiry','daily_summary')
                AND (status='failed' OR (status='pending' AND attempts>0)
                  OR (kind IN ('purchase_settled','repeated_expiry') AND status='sent')
                  OR (status IN ('pending','sent') AND (
                    (kind='pack_credited' AND NOT payload ? 'stripeEvent')
                    OR (kind='pack_reversed' AND NOT payload ? 'reversalKind')))))")
                .bind(activation).fetch_one(&mut *tx).await?;
            if unsafe_overlap {
                tx.rollback().await?;
                anyhow::bail!("reconcile outstanding legacy Shop alerts before handoff");
            }
            sqlx::query("UPDATE credits.shop_activity_progress SET position=$1 WHERE live AND source IN ('start','epoch')")
                .bind(activation).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM credits.shop_activity_progress WHERE live AND source NOT IN ('start','epoch','send','chat.postMessage')").execute(&mut *tx).await?;
            sqlx::query(
                "UPDATE credits.shop_activity SET state=CASE WHEN state='reserved' THEN 'uncertain' ELSE 'expired' END WHERE live AND state IN ('pending','reserved')",
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM credits.shop_activity_proof WHERE live")
                .execute(&mut *tx)
                .await?;
        }
    }
    let started = sqlx::query_scalar(
        "SELECT position FROM credits.shop_activity_progress WHERE live=$1 AND source='start'",
    )
    .bind(live)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(started)
}

// Acquire before any writer changes the epoch's state. A handoff takes
// the exclusive lock and invalidates earlier work before reopening intake.
pub(super) async fn fence(conn: &mut sqlx::PgConnection, s: &Settings) -> Result<()> {
    lock_epoch(conn, s, false).await
}

// Before a POST, abandon a contended reservation snapshot. After
// the reply, wait for the owner and record the known outcome unless
// another epoch actually committed. Never repeat the HTTP request.
pub(super) async fn lock_epoch(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    reserving: bool,
) -> Result<()> {
    if s.live {
        let query = if reserving {
            "SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch' FOR SHARE NOWAIT"
        } else {
            "SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch' FOR SHARE"
        };
        let epoch: i64 = sqlx::query_scalar(query).fetch_one(conn).await?;
        anyhow::ensure!(epoch == s.activation, "Shop activation changed");
    }
    Ok(())
}

#[derive(FromRow)]
struct Fact {
    id: i64,
    kind: String,
    dedupe_key: String,
    payload: Value,
    created: i64,
    stripe_time: Option<i64>,
    delivered: bool,
}

async fn episode(
    pool: &mut sqlx::PgConnection,
    data: &Value,
) -> sqlx::Result<Option<(String, i64, i64, bool)>> {
    sqlx::query_as(include_str!("episode.sql"))
        .bind(data["address"].as_str())
        .bind(
            data["sourceItem"]
                .as_str()
                .or_else(|| data["item"].as_str()),
        )
        .bind(alerts::REPEATED_EXPIRY_WINDOW_SECS)
        .bind(alerts::REPEATED_EXPIRY_ATTEMPTS)
        .bind(data["newest"].as_str())
        .fetch_optional(pool)
        .await
}

// Both senders race for the same decision. In particular a dispute's
// earlier provider record can arrive between them. Once either reader
// commits, later evidence must not transfer the alert to the other.
#[derive(FromRow)]
struct Decision {
    alert_id: i64,
    epoch: i64,
    transition: i64,
    activity_owned: bool,
    delivered: bool,
}

fn payment_key(id: i64, kind: &str, data: &Value) -> String {
    match data["activityKey"].as_str() {
        Some(key) => format!("{kind}:{key}"),
        None => format!("alert:{id}"),
    }
}

// Pin an unresolved payment against both later intake and a sibling
// whose evidence becomes available after the deadline. Zero is outside
// every live epoch. Neither path may infer a send from elapsed time.
pub(in super::super) async fn terminal(
    conn: &mut sqlx::PgConnection,
    id: i64,
    kind: &str,
    data: &Value,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO credits.shop_activity_input
        (live,alert_id,logical_key,epoch,transition,activity_owned,processed)
        VALUES(true,$1,$2,0,0,false,true) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(payment_key(id, kind, data))
    .execute(conn)
    .await?;
    Ok(())
}

async fn decision(
    conn: &mut sqlx::PgConnection,
    key: &str,
    id: i64,
    at: i64,
    start: i64,
    created: i64,
    delivered: bool,
) -> sqlx::Result<Decision> {
    sqlx::query(
        "INSERT INTO credits.shop_activity_input(live,alert_id,logical_key,epoch,transition,activity_owned,delivered,processed)
        VALUES(true,$1,$2,$3,$4,$5,$6,false) ON CONFLICT DO NOTHING",
    )
    .bind(id).bind(key).bind(start).bind(at).bind(created>=start && at>=start && !delivered).bind(delivered)
    .execute(&mut *conn).await?;
    sqlx::query_as(
        "SELECT alert_id,epoch,transition,activity_owned,delivered
         FROM credits.shop_activity_input WHERE live AND logical_key=$1",
    )
    .bind(key)
    .fetch_one(conn)
    .await
}

// Both paths hold the epoch fence. Serialize the decision with reservation
// on the send row. A legacy win bumps its version so an older repeatable
// read snapshot cannot reserve the same salt after this claim commits.
async fn settlement_covered(
    conn: &mut sqlx::PgConnection,
    id: i64,
    data: &Value,
    start: i64,
    now: i64,
) -> sqlx::Result<Option<bool>> {
    // NOWAIT reports contention to the claim savepoint. SKIP LOCKED
    // would misclassify it as missing evidence at the 24-hour boundary.
    if start > 0
        && sqlx::query(
            "SELECT position FROM credits.shop_activity_progress
        WHERE live AND source='send' FOR UPDATE NOWAIT",
        )
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let salt = data["salt"].as_str();
    let chain = data["chainId"].as_i64();
    let hash = data["txHash"].as_str();
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT FROM credits.shop_activity_input
       WHERE live AND alert_id=$1 AND NOT activity_owned)",
    )
    .bind(id)
    .fetch_one(&mut *conn)
    .await?
    {
        return Ok(Some(false));
    }
    // A definitive 429 can still return a reservation to pending. Wait
    // for the outcome instead of permanently skipping the source.
    let (closed, in_flight, ambiguous): (bool, bool, bool) = sqlx::query_as(
        "WITH prior AS (
            SELECT state,epoch,data ? 'settlementSalts' AS recorded,
                coalesce(data->'settlementSalts',data#>'{funding,salts}') salts
            FROM credits.shop_activity WHERE live AND kind='sale'
            AND data->>'network'=$1 AND data->>'hash'=$2
            AND state IN ('sent','uncertain','reserved')
        )
        SELECT coalesce(bool_or(state<>'reserved' AND salts ? $3),false),
               coalesce(bool_or(state='reserved' AND salts ? $3),false),
               coalesce(bool_or(epoch<>$4 AND NOT recorded AND CASE WHEN jsonb_typeof(salts)='array'
                   THEN jsonb_array_length(salts)=0 ELSE true END),false) FROM prior",
    )
    .bind(match chain {
        Some(137) => "matic",
        Some(1) => "ethereum",
        _ => "",
    })
    .bind(hash)
    .bind(salt)
    .bind(start)
    .fetch_one(&mut *conn)
    .await?;
    if closed {
        return Ok(Some(true));
    }
    if in_flight || ambiguous {
        if ambiguous {
            tracing::warn!(
                id,
                "Reconcile earlier Shop receipt without frozen settlement evidence"
            );
        }
        return Ok(None);
    }
    if start > 0 {
        let fee: bool = sqlx::query_scalar(
            "SELECT coalesce(bool_and(sale_kind='publication_fee'),false)
            FROM credits.authorization_lines WHERE authorization_id=$1",
        )
        .bind(salt)
        .fetch_one(&mut *conn)
        .await?;
        if !fee {
            let at:Option<i64>=sqlx::query_scalar("SELECT floor(extract(epoch FROM block_time))::bigint
              FROM credits.usages WHERE salt=$1 AND chain_id=$2 AND tx_hash=$3 AND block_time IS NOT NULL
              ORDER BY block_number,log_index LIMIT 1")
                .bind(salt).bind(chain).bind(hash).fetch_optional(&mut *conn).await?;
            let Some(at) = at else { return Ok(None) };
            if at >= start && now - at < FRESH {
                return Ok(None);
            }
        }
        sqlx::query("UPDATE credits.shop_activity_progress SET position=position WHERE live AND source='send'")
            .execute(&mut *conn).await?;
    }
    terminal(conn, id, alerts::PURCHASE_SETTLED, data).await?;
    Ok(Some(false))
}

// None means the evidence is not available yet. Do not spend a posting
// attempt or mark the financial alarm delivered while ownership is unknown.
pub(in super::super) async fn activity_owns(
    pool: &mut sqlx::PgConnection,
    id: i64,
    kind: &str,
    data: &Value,
    created: i64,
    start: i64,
    now: i64,
) -> sqlx::Result<Option<bool>> {
    if !matches!(
        kind,
        alerts::PACK_CREDITED
            | alerts::PACK_REVERSED
            | alerts::PURCHASE_SETTLED
            | alerts::REPEATED_EXPIRY
            | "dispute_won"
            | super::super::daily_summary::DAILY_SUMMARY
    ) {
        return Ok(Some(false));
    }
    if kind == alerts::PURCHASE_SETTLED {
        return settlement_covered(pool, id, data, start, now).await;
    }
    if start < 0 && kind == super::super::daily_summary::DAILY_SUMMARY {
        return sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM credits.shop_activity_input WHERE live AND alert_id=$1 AND (activity_owned OR delivered))
             OR EXISTS(SELECT FROM credits.alerts a
            JOIN credits.shop_activity p ON p.live AND p.identity='daily_financial:'||a.dedupe_key
            WHERE a.id=$1 AND p.state IN ('sent','uncertain','reserved'))",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .map(Some);
    }
    if let Some(owned) = sqlx::query_scalar(
        "SELECT activity_owned OR delivered FROM credits.shop_activity_input WHERE live AND alert_id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *pool)
    .await?
    {
        return Ok(Some(owned));
    }
    // Older writers did not include enough evidence to safely route a
    // grant or reversal. A new overlapping handoff is rejected at startup.
    // The prior owner must still be able to finish those rows.
    if (created < start
        && data.get("activityKey").is_none()
        && !(kind == alerts::REPEATED_EXPIRY && data["newest"].is_string()))
        || (kind == alerts::PACK_CREDITED && data.get("stripeEvent").is_none())
        || (kind == alerts::PACK_REVERSED && data.get("reversalKind").is_none())
    {
        return Ok(Some(false));
    }
    let mut key = payment_key(id, kind, data);
    if start < 0 {
        // A late sibling can arrive before either reader saw the payment.
        // Elect one legacy owner even when different leases race for it.
        let delivered = match kind {
            alerts::REPEATED_EXPIRY => {
                let Some((first, _, _, sent)) = episode(pool, data).await? else {
                    return Ok(Some(true));
                };
                key = format!(
                    "repeated_expiry:{}:{}:{first}",
                    data["address"], data["item"]
                );
                sent
            }
            alerts::PACK_CREDITED | alerts::PACK_REVERSED => {
                sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM credits.alerts WHERE status='sent'
                 AND kind IN ('pack_credited','pack_reversed','repeated_expiry') AND kind=$1
                 AND coalesce(payload->>'activityKey',payload->>'newest')=$2)",
                )
                .bind(kind)
                .bind(data["activityKey"].as_str())
                .fetch_one(&mut *pool)
                .await?
            }
            _ => return Ok(Some(false)),
        };
        let elected = sqlx::query(
            "INSERT INTO credits.shop_activity_input
            (live,alert_id,logical_key,epoch,transition,activity_owned,processed,delivered)
            VALUES(true,$1,$2,0,0,false,true,$3) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(key)
        .bind(delivered)
        .execute(pool)
        .await?;
        return Ok(Some(delivered || elected.rows_affected() == 0));
    }
    let mut delivered = false;
    let occurred = match kind {
        alerts::PACK_CREDITED | alerts::PACK_REVERSED | "dispute_won" => {
            sqlx::query_as::<_, Fact>(include_str!("ledger.sql"))
                .bind(start.min(created))
                .bind(true)
                .bind(id)
                .fetch_optional(&mut *pool)
                .await?
                .and_then(|f| {
                    delivered = f.delivered;
                    f.stripe_time
                })
        }
        alerts::REPEATED_EXPIRY => {
            // A successful sibling or a resolved episode suppresses both messages.
            let Some((first, at, _, sent)) = episode(pool, data).await? else {
                return Ok(Some(true));
            };
            delivered = sent;
            key = format!(
                "repeated_expiry:{}:{}:{first}",
                data["address"], data["item"]
            );
            Some(at)
        }
        super::super::daily_summary::DAILY_SUMMARY => Some(created),
        _ => return Ok(Some(false)),
    };
    let Some(at) = occurred else { return Ok(None) };
    // A provider clock ahead of the writer cannot transfer an alert
    // created before activation to an intake that cannot see it.
    let d = decision(pool, &key, id, at, start, created, delivered).await?;
    Ok(Some(d.alert_id != id || d.activity_owned || d.delivered))
}

pub(super) async fn unresolved(pool: &PgPool, e: &Event) -> Result<bool> {
    Ok(episode(&mut *pool.acquire().await?, &e.data)
        .await?
        .is_some_and(|(first, _, _, _)| e.data["first"] == first))
}

pub(super) async fn recap(pool: &PgPool, live: bool, day: i64) -> Result<Value> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (omit, incomplete) = super::chain::recap_omissions(&mut tx, live, day).await?;
    let mut result:Value=sqlx::query_scalar("WITH e AS MATERIALIZED (SELECT kind,data FROM credits.shop_activity
            WHERE live=$1 AND identity<>ALL($3) AND (canonical IS NOT NULL OR (NOT data?'block' AND NOT data?'orphan'))
              AND coalesce(canonical_time,occurred) >= $2 AND coalesce(canonical_time,occurred) < $2 + 86400::bigint),
        assets AS (SELECT line->>'label' label,count(*) n FROM e
            CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(data->'lines')='array' THEN data->'lines' END) line WHERE kind='sale' GROUP BY 1)
        SELECT jsonb_build_object('sales',count(*) FILTER(WHERE kind='sale'),
        'buyers',count(DISTINCT data->>'address') FILTER(WHERE kind='sale'),
        'unknownBuyers',count(*) FILTER(WHERE kind='sale' AND data->>'address' IS NULL),
        'collections',count(*) FILTER(WHERE kind='collection'),
        'credits',count(*) FILTER(WHERE data->>'method'='Credits'),
        'mana',count(*) FILTER(WHERE data->>'method'='MANA'),
        'split',count(*) FILTER(WHERE data->>'method'='Credits + MANA'),
        'other',count(*) FILTER(WHERE data->>'method'='other'),
        'unknown',count(*) FILTER(WHERE data->>'method'='unknown'),
        'packs',coalesce(sum((data->>'quantity')::bigint) FILTER(WHERE kind='pack_credited'),0),
        'gross',coalesce(sum((data->>'chargedCents')::bigint) FILTER(WHERE kind='pack_credited' AND lower(data->>'currency')='usd'),0),
        'reversals',count(*) FILTER(WHERE kind='pack_reversed'),
        'reversed',coalesce(sum((data->>'amount')::bigint) FILTER(WHERE kind='pack_reversed' AND lower(data->>'currency')='usd'),0),
        'items',(SELECT jsonb_object_agg(label,n) FROM assets WHERE label IS NOT NULL)) FROM e")
        .bind(live).bind(day).bind(omit).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    result["incomplete"] = json!(incomplete);
    Ok(result)
}

// The webhook's original event time is independent of retries and of the
// time its effects were committed. Read completed facts regardless of the
// legacy webhook's delivery status so a shadow comparison never claims it.
pub(super) async fn intake(pool: &PgPool, s: &Settings, start: i64, now: i64) -> Result<()> {
    // A claim can commit before admission. Even a multi-day outage
    // must close that decision when its source leaves the intake scan.
    if s.live {
        let mut tx = pool.begin().await?;
        fence(&mut tx, s).await?;
        let expired=sqlx::query_scalar::<_,i64>(
            "WITH overdue AS (
              UPDATE credits.shop_activity_input i SET processed=true
              FROM credits.alerts a
              WHERE i.live AND i.epoch=$1 AND i.activity_owned AND NOT i.processed
              AND i.transition<=$2 AND a.id=i.alert_id
              RETURNING i.alert_id,CASE WHEN a.kind='daily_summary' THEN 'daily_financial:'||a.dedupe_key
                  WHEN i.logical_key LIKE 'alert:%' THEN a.kind||':'||a.dedupe_key ELSE i.logical_key END AS card)
             UPDATE credits.alerts SET status='failed',finished_at=timezone('UTC',now()),last_error=$3
             WHERE id IN (SELECT alert_id FROM overdue WHERE NOT EXISTS (
               SELECT FROM credits.shop_activity p WHERE p.live AND p.identity=overdue.card))
               AND status IN ('pending','skipped') RETURNING id")
            .bind(s.activation).bind(now-super::FINANCIAL_WINDOW).bind(super::DEADLINE_REASON)
            .fetch_all(&mut *tx).await?;
        tx.commit().await?;
        for id in expired {
            tracing::warn!(
                id,
                reason = super::DEADLINE_REASON,
                "Unadmitted Shop financial notice expired"
            );
        }
    }
    let facts = sqlx::query_as::<_, Fact>(include_str!("ledger.sql"))
        .bind(start.max(now.div_euclid(86400) * 86400 - 86400))
        .bind(s.live)
        .bind(None::<i64>)
        .fetch_all(pool)
        .await?;
    // Acknowledge source rows independently of the event key. Multiple
    // attempts can collapse onto a single checkout, or produce no post.
    // Crash before acknowledgement is safe because admission is idempotent.
    let mut processed = Vec::new();
    for fact in facts {
        if fact.created > now {
            continue;
        }
        processed.push(fact.id);
        let mut delivered = fact.delivered;
        let mut data = fact.payload;
        let mut id = format!("{}:{}", fact.kind, fact.dedupe_key);
        let occurred = match fact.kind.as_str() {
            super::super::daily_summary::DAILY_SUMMARY => {
                // Retain the original operator report and its accounting basis
                // separately from the activity channel's purchase counts.
                // A report for the day before activation still needs an
                // owner even though the public recap below is ineligible.
                if s.live {
                    let mut tx = pool.begin().await?;
                    fence(&mut tx, s).await?;
                    let d = decision(
                        &mut tx,
                        &payment_key(fact.id, &fact.kind, &data),
                        fact.id,
                        fact.created,
                        start,
                        fact.created,
                        delivered,
                    )
                    .await?;
                    tx.commit().await?;
                    if d.epoch != start || (!d.activity_owned && !d.delivered) {
                        continue;
                    }
                    if d.delivered {
                        data["legacyDelivered"] = json!(true);
                    }
                }
                admit(
                    pool,
                    s,
                    &Event {
                        identity: format!("daily_financial:{}", fact.dedupe_key),
                        kind: "daily_financial".into(),
                        occurred: fact.created,
                        due: now,
                        data,
                        batch: None,
                    },
                )
                .await?;
                let date = &fact.dedupe_key;
                let Some(closed) = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .ok()
                    .filter(|d| d.to_string() == *date)
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                else {
                    tracing::warn!(id = fact.id, "Malformed Shop summary day");
                    continue;
                };
                let day = closed.and_utc().timestamp();
                if day < start || day + 86400 > fact.created {
                    continue;
                }
                data = recap(pool, s.live, day).await?;
                data["day"] = json!(date);
                fact.created
            }
            alerts::REPEATED_EXPIRY => {
                data["sourceItem"] = data["item"].clone();
                let Some((first, expired, attempts, sent)) =
                    episode(&mut *pool.acquire().await?, &data).await?
                else {
                    continue;
                };
                delivered |= sent;
                id = format!(
                    "repeated_expiry:{}:{}:{first}",
                    data["address"], data["sourceItem"]
                );
                data["first"] = json!(first);
                data["attempts"] = json!(attempts);
                if let Some((contract, id)) = data["item"]
                    .as_str()
                    .and_then(|v| v.split_once(':'))
                    .map(|(a, b)| (a.to_owned(), b.to_owned()))
                {
                    data["name"] = json!(format!("Item #{id}"));
                    if id.bytes().all(|c| c.is_ascii_digit()) && id.len() <= 78 {
                        let name:Option<String>=sqlx::query_scalar("SELECT name FROM shop.items WHERE network='matic' AND contract_address=$1 AND item_id=$2::text::numeric")
                            .bind(&contract).bind(&id).fetch_optional(pool).await?;
                        if let Some(name) = name {
                            data["name"] = json!(name)
                        }
                        data["contract"] = json!(contract);
                        data["item"] = json!(id);
                    }
                }
                expired
            }
            _ => {
                let Some(at) = fact.stripe_time else { continue };
                if let Some(key) = data["activityKey"].as_str() {
                    id = format!("{}:{key}", fact.kind)
                }
                at
            }
        };
        if occurred > now {
            processed.pop();
            continue;
        }
        let occurred = if s.live {
            let mut tx = pool.begin().await?;
            fence(&mut tx, s).await?;
            let key = if fact.kind == alerts::REPEATED_EXPIRY {
                id.clone()
            } else {
                payment_key(fact.id, &fact.kind, &data)
            };
            let d = decision(
                &mut tx,
                &key,
                fact.id,
                occurred,
                start,
                fact.created,
                delivered,
            )
            .await?;
            tx.commit().await?;
            if d.alert_id != fact.id || d.epoch != start || d.transition < start {
                continue;
            }
            if d.delivered && fact.kind != super::super::daily_summary::DAILY_SUMMARY {
                data["legacyDelivered"] = json!(true);
            }
            d.transition
        } else if occurred < start {
            continue;
        } else {
            occurred
        };
        data["alertKey"] = json!(fact.dedupe_key);
        admit(
            pool,
            s,
            &Event {
                identity: id,
                kind: fact.kind,
                occurred,
                due: now,
                data,
                batch: None,
            },
        )
        .await?;
    }
    let mut tx = pool.begin().await?;
    fence(&mut tx, s).await?;
    sqlx::query("INSERT INTO credits.shop_activity_input(live,alert_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT(live,alert_id) DO UPDATE SET processed=true")
        .bind(s.live).bind(processed).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
