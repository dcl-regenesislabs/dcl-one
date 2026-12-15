use super::{DEADLINE_REASON, Event, FINANCIAL, FINANCIAL_WINDOW, FRESH, Settings, cards};
use crate::http::Outbound;
use anyhow::{Result, ensure};
use chrono::Utc;
use sqlx::{Acquire, PgPool};
use std::time::Duration;
use uuid::Uuid;

const MAX_SHARED_PAUSE: i64 = 30 * 60;
// Far longer than the 10-second outer POST bound. An abandoned activity
// reservation can close only as uncertain, never as deliverable.
const RESERVATION_GRACE: i64 = 120;
const NO_ACK: &str = "No recorded acknowledgement within 120s of reservation";

fn destination(kind: &str) -> &'static str {
    if matches!(
        kind,
        "sale" | "collection" | "daily_summary" | "pack_credited"
    ) {
        "activity"
    } else {
        "private_ops"
    }
}

fn definitive_refusal(code: &str) -> Option<&'static str> {
    // Only allowlisted, documented non-acceptance. Never retry
    // internal_error, fatal_error or an unknown provider response.
    const CODES: &[&str] = &[
        "access_denied",
        "account_inactive",
        "app_access_restricted",
        "channel_not_found",
        "ekm_access_denied",
        "enterprise_is_restricted",
        "invalid_auth",
        "invalid_blocks",
        "invalid_blocks_format",
        "invalid_arguments",
        "invalid_metadata_format",
        "invalid_metadata_schema",
        "is_archived",
        "markdown_text_conflict",
        "missing_argument",
        "missing_scope",
        "msg_blocks_too_long",
        "msg_too_long",
        "no_permission",
        "no_text",
        "not_allowed_token_type",
        "not_authed",
        "not_in_channel",
        "org_login_required",
        "posting_to_channel_denied",
        "restricted_action",
        "restricted_action_read_only_channel",
        "restricted_action_thread_only_channel",
        "team_access_not_granted",
        "team_not_found",
        "token_expired",
        "token_revoked",
        "too_many_attachments",
    ];
    CODES.iter().copied().find(|&reason| reason == code)
}

pub(super) enum Outcome {
    Sent(String),
    Refused(i64),
    Rejected(&'static str, i64),
    Uncertain,
    Shadow,
}

async fn post(http: &Outbound, endpoint: &str, token: &str, body: serde_json::Value) -> Outcome {
    let r = match http
        .post(endpoint)
        .max_redirects(0)
        .header("authorization", format!("Bearer {token}"))
        .timeout(Duration::from_secs(8))
        .json(&body)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) if super::alerts::before_send(&error) => {
            return Outcome::Rejected("connection_failed", 60);
        }
        Err(_) => return Outcome::Uncertain,
    };
    let delay = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(60)
        .max(1);
    let status = r.status();
    if status.as_u16() == 429 {
        return Outcome::Refused(delay);
    }
    if status.is_server_error() || status.is_redirection() {
        return Outcome::Uncertain;
    }
    let Ok(answer) = r.json::<serde_json::Value>().await else {
        return Outcome::Uncertain;
    };
    // A Slack failure can still have side effects. Only explicit,
    // documented refusal before posting permits a financial retry.
    match (answer["ok"].as_bool(), answer["error"].as_str()) {
        (Some(true), _) if status.is_success() => {
            Outcome::Sent(answer["ts"].as_str().unwrap_or("").to_owned())
        }
        (Some(false), Some(code)) => definitive_refusal(code)
            .map_or(Outcome::Uncertain, |reason| {
                Outcome::Rejected(reason, delay)
            }),
        _ => Outcome::Uncertain,
    }
}

#[cfg(test)]
pub(super) async fn reserve(
    pool: &PgPool,
    s: &Settings,
    now: i64,
    verified: Option<&[Event]>,
) -> Result<Vec<Event>> {
    reserve_for(pool, s, now, verified, false).await
}

// One lock for both channels serializes retries and rate limits across
// replicas. Repeat the same selection after the header check.
async fn reserve_for(
    pool: &PgPool,
    s: &Settings,
    now: i64,
    verified: Option<&[Event]>,
    financial_only: bool,
) -> Result<Vec<Event>> {
    if verified.is_some_and(<[Event]>::is_empty) {
        return Ok(Vec::new());
    }
    match reserve_snapshot(pool, s, now, verified, financial_only).await {
        // Never carry this snapshot through contention. PostgreSQL
        // aborted the reservation. Revalidate on the next pass.
        Err(error)
            if matches!(error.downcast_ref::<sqlx::Error>(),
            Some(sqlx::Error::Database(db)) if matches!(db.code().as_deref(),Some("40001"|"55P03"))) =>
        {
            Ok(Vec::new())
        }
        other => other,
    }
}

// The receipt can prove a sale after its financial alarm went to the
// webhook. Never attribute a cart total to just the remaining salts.
async fn freeze_payment(conn: &mut sqlx::PgConnection, row: &mut Event, live: bool) -> Result<()> {
    let evidence = if row.batch.is_some() {
        &row.data["settlementSalts"]
    } else if row.data["validation"]["funding"]["salts"].is_array() {
        &row.data["validation"]["funding"]["salts"]
    } else {
        &row.data["funding"]["salts"]
    };
    let mut salts: Vec<String> = if matches!(row.field("method"), "Credits" | "Credits + MANA") {
        evidence
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(str::to_owned))
            .collect()
    } else {
        Vec::new()
    };
    if live
        && !salts.is_empty()
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM credits.alerts a
        LEFT JOIN credits.shop_activity_input i ON i.live AND i.alert_id=a.id
        WHERE a.kind='purchase_settled' AND a.dedupe_key=ANY($1)
        AND (NOT i.activity_owned OR a.status='sent' OR (a.status='pending' AND a.attempts>0)))",
        )
        .bind(&salts)
        .fetch_one(conn)
        .await?
    {
        salts.clear();
        row.data["payment"] = serde_json::json!("Payment details unavailable");
        row.data["method"] = serde_json::json!("unknown");
    }
    row.data["settlementSalts"] = serde_json::json!(salts);
    Ok(())
}

// A locked sale must not hold up refunds, deadlines or handback.
// Keep a refused batch together by rolling back the whole activity sweep.
async fn sweep_activity(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    now: i64,
) -> sqlx::Result<Vec<(Uuid, String)>> {
    // RELEASE SAVEPOINT preserves SET LOCAL. Restore the caller's
    // timeout on success. A rollback restores it on failure.
    let prior: String = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
        .fetch_one(&mut *conn)
        .await?;
    sqlx::query("SET LOCAL lock_timeout='100ms'")
        .execute(&mut *conn)
        .await?;
    // Do not change queue order to time a reservation. Older reservations
    // stored the attempt clock in due. Reconcile even during cooldown.
    let abandoned = sqlx::query_as::<_, (Uuid, String)>(
        "UPDATE credits.shop_activity SET state='uncertain',
             data=data||jsonb_build_object('terminalReason',$4::text)
             WHERE live=$1 AND state='reserved' AND kind<>ALL($3)
               AND coalesce((data->>'reservedAt')::bigint,due)<=$2
             RETURNING batch,kind",
    )
    .bind(s.live)
    .bind(now - RESERVATION_GRACE)
    .bind(&FINANCIAL[..])
    .bind(NO_ACK)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE credits.shop_activity SET state='expired',
            due=CASE WHEN canonical?'pendingHeader' AND batch IS NULL THEN 0 ELSE due END
         WHERE live=$1 AND state='pending' AND kind<>ALL($3) AND (occurred <= $2 OR batch IN
           (SELECT batch FROM credits.shop_activity WHERE live=$1 AND state='pending'
              AND batch IS NOT NULL AND occurred <= $2))",
    )
    .bind(s.live)
    .bind(now - FRESH)
    .bind(&FINANCIAL[..])
    .execute(&mut *conn)
    .await?;
    sqlx::query("SELECT set_config('lock_timeout',$1,true)")
        .bind(prior)
        .execute(&mut *conn)
        .await?;
    Ok(abandoned)
}

async fn reserve_snapshot(
    pool: &PgPool,
    s: &Settings,
    now: i64,
    verified: Option<&[Event]>,
    mut financial_only: bool,
) -> Result<Vec<Event>> {
    let mut tx = pool.begin().await?;
    if verified.is_some() {
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
    }
    super::ledger::lock_epoch(&mut tx, s, true).await?;
    let due: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM credits.shop_activity
        WHERE live=$1 AND state='pending' AND (due<=$2 OR occurred<=$3))
        OR EXISTS(SELECT FROM credits.shop_activity WHERE live=$1 AND state='reserved'
            AND ((occurred<=$4 AND kind=ANY($5)) OR
                 (kind<>ALL($5) AND coalesce((data->>'reservedAt')::bigint,due)<=$6)))",
    )
    .bind(s.live)
    .bind(now)
    .bind(now - FRESH)
    .bind(now - FINANCIAL_WINDOW)
    .bind(&FINANCIAL[..])
    .bind(now - RESERVATION_GRACE)
    .fetch_one(&mut *tx)
    .await?;
    if !due {
        tx.commit().await?;
        return Ok(vec![]);
    }
    let next: i64 = sqlx::query_scalar(
        "SELECT greatest(s.position,provider.position)
        FROM credits.shop_activity_progress s LEFT JOIN credits.shop_activity_progress provider
        ON provider.live=s.live AND provider.source='chat.postMessage'
        WHERE s.live=$1 AND s.source='send' FOR UPDATE OF s NOWAIT",
    )
    .bind(s.live)
    .fetch_one(&mut *tx)
    .await?;
    // A refused batch can be retried only while every member is eligible.
    if verified.is_none() {
        let mut check = tx.begin().await?;
        match sweep_activity(&mut check, s, now).await {
            Ok(abandoned) => {
                check.commit().await?;
                for (batch, kind) in abandoned {
                    tracing::warn!(%batch,kind,destination=destination(&kind),reason=NO_ACK, "Shop activity outcome uncertain");
                }
            }
            Err(error) => {
                check.rollback().await?;
                let state = error
                    .as_database_error()
                    .and_then(|db| db.code())
                    .unwrap_or_default();
                tracing::warn!(sqlstate=%state,"Shop activity cleanup deferred, continuing financial dispatch");
                financial_only = true;
            }
        }
        // A busy overdue row keeps its state and its attempt until the
        // next pass. Neither it nor a backlog may enter a new batch.
        let overdue = sqlx::query_as::<_, (String, String, i64)>(
            "WITH expiring AS MATERIALIZED (
               SELECT live,identity FROM credits.shop_activity
               WHERE live=$1 AND state IN ('pending','reserved') AND occurred<=$2 AND kind=ANY($3)
               ORDER BY occurred,identity LIMIT 128 FOR UPDATE SKIP LOCKED
             )
             UPDATE credits.shop_activity a SET
               state=CASE WHEN a.state='reserved' THEN 'uncertain' ELSE 'expired' END,
               data=a.data||jsonb_build_object('terminalReason',$4::text)
             FROM expiring e WHERE a.live=e.live AND a.identity=e.identity
             RETURNING a.kind,a.state,a.occurred",
        )
        .bind(s.live)
        .bind(now - FINANCIAL_WINDOW)
        .bind(&FINANCIAL[..])
        .bind(DEADLINE_REASON)
        .fetch_all(&mut *tx)
        .await?;
        for (kind, state, occurred) in overdue {
            tracing::warn!(
                live = s.live,
                kind,
                state,
                occurred,
                reason = DEADLINE_REASON,
                "Shop financial notice reached its deadline"
            );
        }
    }
    if next > now {
        tx.commit().await?;
        return Ok(vec![]);
    }
    let mut rows=sqlx::query_as::<_,Event>(
        "WITH head AS (SELECT * FROM credits.shop_activity WHERE live=$1 AND epoch=$3 AND state='pending' AND due<=$2
             AND (NOT $4 OR kind=ANY($5)) AND (kind<>ALL($5) OR occurred>$6)
             ORDER BY (kind=ANY($5)) DESC,due,identity LIMIT 1 FOR UPDATE SKIP LOCKED)
         SELECT a.identity,a.kind,a.occurred,a.due,a.data||jsonb_build_object('validation',a.canonical) AS data,a.batch FROM credits.shop_activity a,head h
         WHERE a.live=$1 AND a.epoch=$3 AND a.state='pending' AND a.due<=$2
         AND (a.kind<>ALL($5) OR a.occurred>$6)
         AND (a.identity=h.identity OR (h.batch IS NOT NULL AND a.batch=h.batch)
            OR (h.batch IS NULL AND a.batch IS NULL AND h.kind='sale' AND a.kind='sale' AND a.data->>'window'=h.data->>'window'))
         ORDER BY a.occurred,a.data->>'network',(a.data->>'block')::bigint,
                  (a.data->>'index')::integer,a.identity LIMIT 5 FOR UPDATE OF a NOWAIT")
        .bind(s.live).bind(now).bind(s.activation).bind(financial_only).bind(&FINANCIAL[..]).bind(now-FINANCIAL_WINDOW).fetch_all(&mut *tx).await?;
    if rows.is_empty() {
        tx.commit().await?;
        return Ok(rows);
    }
    let Some(verified) = verified else {
        tx.commit().await?;
        return Ok(rows);
    };
    // A repair may commit while the header request is in flight.
    if rows.len() != verified.len()
        || rows.iter().any(|e| e.occurred <= now - e.lifetime())
        || rows
            .iter()
            .zip(verified)
            .any(|(a, b)| a.identity != b.identity || a.data["validation"] != b.data["validation"])
    {
        // A fresh pass may immediately try these rows with NOWAIT.
        tx.rollback().await?;
        return Ok(Vec::new());
    }
    for row in &rows {
        if !super::chain::revision_ready(&mut tx, s, row).await? {
            tx.rollback().await?;
            return Ok(Vec::new());
        }
    }
    let batch = rows[0].batch.unwrap_or_else(Uuid::new_v4);
    let attempt = Uuid::new_v4().to_string();
    for row in &mut rows {
        row.data["dispatchAttempt"] = serde_json::json!(attempt);
        row.data["reservedAt"] = serde_json::json!(now);
        if row.sale() {
            freeze_payment(&mut tx, row, s.live).await?;
        }
    }
    let keys = rows.iter().map(|r| r.identity.as_str()).collect::<Vec<_>>();
    let frozen: Vec<_> = rows.iter().map(|r| r.data.clone()).collect();
    let n = sqlx::query(
        "UPDATE credits.shop_activity a SET state='reserved',batch=$1,
        data=f.data-'validation',canonical=canonical-'pendingHeader'
        FROM unnest($3::text[],$4::jsonb[]) AS f(identity,data)
        WHERE live=$2 AND a.identity=f.identity AND state='pending'",
    )
    .bind(batch)
    .bind(s.live)
    .bind(keys)
    .bind(frozen)
    .execute(&mut *tx)
    .await?;
    ensure!(
        n.rows_affected() == rows.len() as u64,
        "concurrent Shop reservation"
    );
    sqlx::query(
        "UPDATE credits.shop_activity_progress SET position=$2 WHERE live=$1 AND source='send'",
    )
    .bind(s.live)
    .bind(now + 2)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(rows
        .into_iter()
        .map(|mut r| {
            r.batch = Some(batch);
            r
        })
        .collect())
}

// A 429 or proven rejection can reach storage after the grace sweep.
// Serialize with both the active and returned webhook claims. Only the
// sender that holds the exact attempt can disprove a swept outcome.
async fn reconcile_refusal(
    conn: &mut sqlx::PgConnection,
    s: &Settings,
    batch: Uuid,
    attempt: &str,
    now: i64,
    reason: &str,
) -> Result<()> {
    let owner: i64 = sqlx::query_scalar(
        "SELECT position FROM credits.shop_activity_progress
        WHERE live AND source='epoch' FOR UPDATE",
    )
    .fetch_one(&mut *conn)
    .await?;
    let (closed,reopened):(i64,i64)=sqlx::query_as(
        "WITH declined AS (
            UPDATE credits.shop_activity SET state='rejected',
                data=(data-'terminalReason')||jsonb_build_object('rejection',$5::text)
            WHERE live AND batch=$1 AND epoch=$2 AND data->>'dispatchAttempt'=$3
                AND state='uncertain' AND data->>'terminalReason'=$4
            RETURNING data,kind
        ), restored AS (
            UPDATE credits.alerts a SET status='pending',attempts=0,finished_at=NULL,
                 next_attempt_at=to_timestamp($6::bigint) AT TIME ZONE 'UTC',last_error=NULL
            FROM declined d CROSS JOIN LATERAL
                jsonb_array_elements_text(d.data->'settlementSalts') AS debit(salt)
            WHERE d.kind='sale' AND a.kind='purchase_settled' AND a.status='skipped'
              AND a.dedupe_key=debit.salt AND a.payload->>'salt'=debit.salt
              AND a.payload->>'txHash'=d.data->>'hash'
              AND a.payload->>'chainId'=CASE d.data->>'network' WHEN 'matic' THEN '137' WHEN 'ethereum' THEN '1' END
            RETURNING a.id
        ) SELECT (SELECT count(*) FROM declined),(SELECT count(*) FROM restored)")
        .bind(batch).bind(s.activation).bind(attempt).bind(NO_ACK).bind(reason).bind(now)
        .fetch_one(&mut *conn).await?;
    ensure!(
        owner == s.activation || closed > 0,
        "Shop activation changed"
    );
    if closed > 0 {
        tracing::warn!(%batch,closed,reopened,reason,"Reconciled a proven refusal after Shop reservation recovery");
    }
    Ok(())
}

#[cfg(test)]
pub(super) async fn finish(
    pool: &PgPool,
    s: &Settings,
    batch: Uuid,
    now: i64,
    outcome: Outcome,
) -> Result<()> {
    let attempt: String = sqlx::query_scalar(
        "SELECT data->>'dispatchAttempt' FROM credits.shop_activity WHERE batch=$1 LIMIT 1",
    )
    .bind(batch)
    .fetch_one(pool)
    .await?;
    finish_attempt(pool, s, batch, &attempt, now, outcome).await
}

pub(super) async fn finish_attempt(
    pool: &PgPool,
    s: &Settings,
    batch: Uuid,
    attempt: &str,
    now: i64,
    outcome: Outcome,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let refusal = match &outcome {
        Outcome::Refused(_) => Some("rate_limited"),
        Outcome::Rejected(reason, _) => Some(*reason),
        _ => None,
    };
    if let Some(reason) = refusal.filter(|_| s.live) {
        reconcile_refusal(&mut tx, s, batch, attempt, now, reason).await?;
    } else if let Err(error) = super::ledger::fence(&mut tx, s).await {
        // A confirmed acknowledgement can outlive a handback.
        if !matches!(outcome, Outcome::Sent(_)) || error.is::<sqlx::Error>() {
            return Err(error);
        }
    }
    let live = s.live;
    let mut ts = None;
    let state = match outcome {
        Outcome::Shadow => "shadow",
        Outcome::Sent(t) => {
            ts = Some(t);
            "sent"
        }
        Outcome::Refused(delay) => {
            let until = now.saturating_add(delay.min(MAX_SHARED_PAUSE));
            sqlx::query("UPDATE credits.shop_activity_progress SET position=greatest(position,$2) WHERE live=$1 AND source='send'")
                .bind(live).bind(until).execute(&mut *tx).await?;
            if delay > MAX_SHARED_PAUSE {
                // Both channels use the same method in one workspace. The
                // independent legacy webhook can take over during this hold.
                tracing::error!(
                    delay,
                    "Slack chat.postMessage restricted beyond 30 minutes. Review financial handback immediately"
                );
                sqlx::query(
                    "INSERT INTO credits.shop_activity_progress AS p(live,source,position)
                    VALUES($1,'chat.postMessage',$2) ON CONFLICT(live,source) DO UPDATE
                    SET position=greatest(p.position,excluded.position)",
                )
                .bind(live)
                .bind(now.saturating_add(delay))
                .execute(&mut *tx)
                .await?;
            }
            "pending"
        }
        Outcome::Rejected(reason, delay) => {
            let result=sqlx::query_as::<_,(String,String)>(
                "UPDATE credits.shop_activity SET
                    state=CASE WHEN kind<>ALL($2) THEN 'rejected'
                          WHEN occurred<=$3 THEN 'expired' ELSE 'pending' END,
                    due=CASE WHEN $6='dispatch_deadline' THEN $5
                        ELSE greatest($4,$5+least(1800,coalesce((data->>'retryDelay')::int,60))) END,
                    data=data||jsonb_build_object('rejection',$6::text)
                        || CASE WHEN $6='dispatch_deadline' THEN '{}'::jsonb ELSE
                        jsonb_build_object('retryDelay',least(1800,coalesce((data->>'retryDelay')::int,60)*2)) END
                        || CASE WHEN occurred<=$3 AND kind=ANY($2) THEN jsonb_build_object('terminalReason',$7::text) ELSE '{}'::jsonb END
                 WHERE batch=$1 AND state='reserved' AND data->>'dispatchAttempt'=$8 RETURNING kind,state")
                .bind(batch).bind(&FINANCIAL[..]).bind(now-FINANCIAL_WINDOW)
                .bind(now.saturating_add(delay)).bind(now).bind(reason).bind(DEADLINE_REASON).bind(attempt)
                .fetch_all(&mut *tx).await?;
            tx.commit().await?;
            for (kind, state) in result {
                let destination = destination(&kind);
                tracing::warn!(
                    %batch,kind,reason,
                    destination,
                    state,
                    "Shop activity could not be posted"
                );
            }
            return Ok(());
        }
        Outcome::Uncertain => "uncertain",
    };
    let kinds=sqlx::query_scalar::<_,String>(
        "UPDATE credits.shop_activity SET
            state=CASE WHEN $2='pending' AND kind=ANY($5) AND occurred<=$6 THEN 'expired' ELSE $2 END,
            data=CASE WHEN $2='sent' THEN data-'terminalReason'
                WHEN $2='pending' AND kind=ANY($5) AND occurred<=$6 THEN data||jsonb_build_object('terminalReason',$7::text)
                ELSE data END,
            slack_ts=$3 WHERE batch=$1 AND live=$4 AND data->>'dispatchAttempt'=$8 AND (state='reserved' OR (state='uncertain' AND $2='sent')) RETURNING kind",
    )
    .bind(batch)
    .bind(state)
    .bind(ts)
    .bind(s.live).bind(&FINANCIAL[..]).bind(now-FINANCIAL_WINDOW).bind(DEADLINE_REASON).bind(attempt)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if !matches!(state, "sent" | "shadow") {
        for kind in kinds {
            tracing::warn!(%batch,kind,destination=destination(&kind),state,"Shop activity delivery outcome");
        }
    }
    Ok(())
}

pub(super) async fn dispatch(pool: &PgPool, s: &Settings, http: &Outbound) -> Result<usize> {
    // A stalled or invalid sale must not prevent a refund or expiry.
    let financial_only = !matches!(
        tokio::time::timeout(Duration::from_secs(3), super::chain::resolve(pool, s)).await,
        Ok(Ok(()))
    );
    if financial_only {
        tracing::warn!("Shop sale enrichment deferred, continuing financial dispatch");
    }
    let now = Utc::now().timestamp();
    let mut verified = Vec::new();
    for row in reserve_for(pool, s, now, None, financial_only).await? {
        let valid = tokio::time::timeout(
            Duration::from_secs(3),
            super::chain::current(pool, s, http, &row),
        )
        .await;
        if row.sale() && row.batch.is_none() && !matches!(valid, Ok(Ok(Some(true)))) {
            // Preserve a previously verified anchor for an independent
            // retry if the header read was transient. Neither a flagged
            // proof nor the held sale is eligible for a complete recap.
            sqlx::query("UPDATE credits.shop_activity SET
                canonical=canonical||jsonb_build_object('pendingHeader',true),due=least($5,occurred+$6)
                WHERE live=$1 AND epoch=$2 AND identity=$3 AND coalesce(canonical,'null'::jsonb)=$4
                  AND state='pending' AND batch IS NULL")
                .bind(s.live).bind(s.activation).bind(&row.identity).bind(&row.data["validation"])
                .bind(now+60).bind(FRESH-15).execute(pool).await?;
            return Ok(0);
        }
        if matches!(valid, Ok(Ok(Some(false)))) {
            sqlx::query("UPDATE credits.shop_activity SET state='expired',canonical=CASE WHEN identity=$2 THEN NULL ELSE canonical END,data=CASE WHEN identity=$2 THEN data||'{\"orphan\":true}'::jsonb ELSE data END WHERE live=$1 AND state='pending' AND epoch=$4 AND (identity=$2 OR batch=$3)
                AND EXISTS(SELECT FROM credits.shop_activity target WHERE target.live=$1 AND target.identity=$2
                   AND coalesce(target.canonical,'null'::jsonb)=$5 FOR UPDATE)")
               .bind(s.live).bind(&row.identity).bind(row.batch).bind(s.activation).bind(&row.data["validation"]).execute(pool).await?;
            return Ok(0);
        }
        if !matches!(valid, Ok(Ok(Some(true)))) {
            tracing::warn!(
                network = row.field("network"),
                venue = row.field("venue"),
                "Shop batch awaiting canonical publication"
            );
            sqlx::query("UPDATE credits.shop_activity SET due=$3 WHERE live=$1 AND state='pending' AND epoch=$5 AND (identity=$2 OR batch=$4)
                AND EXISTS(SELECT FROM credits.shop_activity target WHERE target.live=$1 AND target.identity=$2
                   AND coalesce(target.canonical,'null'::jsonb)=$6 FOR UPDATE)")
              .bind(s.live).bind(&row.identity).bind(now+60).bind(row.batch).bind(s.activation).bind(&row.data["validation"]).execute(pool).await?;
            return Ok(0);
        }
        verified.push(row);
    }
    if verified.is_empty() {
        return Ok(0);
    }
    let now = Utc::now().timestamp();
    let rows = reserve_for(pool, s, now, Some(&verified), financial_only).await?;
    deliver_reserved(pool, s, http, &rows, now).await
}

pub(super) async fn deliver_reserved(
    pool: &PgPool,
    s: &Settings,
    http: &Outbound,
    rows: &[Event],
    reserved_at: i64,
) -> Result<usize> {
    let Some(head) = rows.first() else {
        return Ok(0);
    };
    let batch = head.batch.expect("reserved batch");
    let attempt = head.field("dispatchAttempt");
    let body = cards::render(s, rows);
    let now = Utc::now().timestamp();
    for row in rows {
        tracing::info!(
            live = s.live,
            kind = row.kind,
            network = row.field("network"),
            venue = row.field("venue"),
            age = now - row.occurred,
            method = row.field("method"),
            "Shop dispatch age"
        );
    }
    let outcome = if s.live {
        let endpoint = "https://slack.com/api/chat.postMessage";
        #[cfg(test)]
        let endpoint = s.test_endpoint.as_deref().unwrap_or(endpoint);
        // A commit can itself take longer than the remaining window.
        // No transport has started. Settle this exact attempt explicitly.
        let start = Utc::now().timestamp();
        if start >= reserved_at + RESERVATION_GRACE - 15
            || rows.iter().any(|e| e.occurred <= start - e.lifetime())
        {
            finish_attempt(
                pool,
                s,
                batch,
                attempt,
                start,
                Outcome::Rejected("dispatch_deadline", 0),
            )
            .await?;
            return Ok(0);
        }
        // Include DNS and reading the response in the outer deadline.
        tokio::time::timeout(
            Duration::from_secs(10),
            post(http, endpoint, &s.token, body),
        )
        .await
        .unwrap_or(Outcome::Uncertain)
    } else {
        Outcome::Shadow
    };
    finish_attempt(pool, s, batch, attempt, Utc::now().timestamp(), outcome).await?;
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn one_request_even_when_the_server_returns_an_ambiguous_error() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let capture = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", listener.local_addr().unwrap());
        let app = axum::Router::new().route(
            "/hook",
            axum::routing::post(move || async move {
                capture.fetch_add(1, Ordering::SeqCst);
                axum::http::StatusCode::BAD_GATEWAY
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert!(matches!(
            post(
                &Outbound::for_tests(),
                &url,
                "example",
                serde_json::json!({})
            )
            .await,
            Outcome::Uncertain
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
    }
}
