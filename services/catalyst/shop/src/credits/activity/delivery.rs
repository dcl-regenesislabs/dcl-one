use super::{Event, FRESH, Settings, cards};
use crate::http::Outbound;
use anyhow::{Result, ensure};
use chrono::Utc;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

pub(super) enum Outcome {
    Sent(String),
    Refused(i64),
    Rejected,
    Uncertain,
    Shadow,
}

async fn post(http: &Outbound, endpoint: &str, token: &str, body: serde_json::Value) -> Outcome {
    let Ok(r) = http
        .post(endpoint)
        .max_redirects(0)
        .header("authorization", format!("Bearer {token}"))
        .timeout(Duration::from_secs(8))
        .json(&body)
        .send()
        .await
    else {
        return Outcome::Uncertain;
    };
    if r.status().as_u16() == 429 {
        let delay = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(60);
        return Outcome::Refused(delay.max(1));
    }
    if r.status().is_server_error() {
        return Outcome::Uncertain;
    }
    if !r.status().is_success() {
        return Outcome::Rejected;
    }
    let Ok(answer) = r.json::<serde_json::Value>().await else {
        return Outcome::Uncertain;
    };
    match answer["ok"].as_bool() {
        Some(true) => Outcome::Sent(answer["ts"].as_str().unwrap_or("").to_owned()),
        Some(false) => Outcome::Rejected,
        None => Outcome::Uncertain,
    }
}

// One lock for both channels also serializes retries and rate limits across
// replicas. Once committed, a reservation has no automatic expiry.
pub(super) async fn reserve(
    pool: &PgPool,
    s: &Settings,
    now: i64,
    verified: Option<&[String]>,
) -> Result<Vec<Event>> {
    let mut tx = pool.begin().await?;
    let next:i64=sqlx::query_scalar("SELECT position FROM credits.shop_activity_progress WHERE live=$1 AND source='send' FOR UPDATE")
        .bind(s.live).fetch_one(&mut *tx).await?;
    if s.live {
        let epoch:i64=sqlx::query_scalar("SELECT position FROM credits.shop_activity_progress WHERE live AND source='epoch' FOR SHARE").fetch_one(&mut *tx).await?;
        ensure!(epoch == s.activation, "Shop activation changed");
    }
    if next > now {
        return Ok(vec![]);
    }
    // A refused batch can be retried only while every member is eligible.
    sqlx::query(
        "UPDATE credits.shop_activity SET state='expired'
         WHERE live=$1 AND state='pending' AND (occurred <= $2 OR batch IN
           (SELECT batch FROM credits.shop_activity WHERE live=$1 AND state='pending'
              AND batch IS NOT NULL AND occurred <= $2))",
    )
    .bind(s.live)
    .bind(now - FRESH)
    .execute(&mut *tx)
    .await?;
    let rows=sqlx::query_as::<_,Event>(
        "WITH head AS (SELECT * FROM credits.shop_activity WHERE live=$1 AND state='pending' AND due<=$2 ORDER BY due,identity LIMIT 1)
         SELECT a.identity,a.kind,a.occurred,a.due,a.data,a.batch FROM credits.shop_activity a,head h
         WHERE a.live=$1 AND a.state='pending' AND a.due<=$2
         AND (a.identity=h.identity OR (h.batch IS NOT NULL AND a.batch=h.batch)
            OR (h.batch IS NULL AND a.batch IS NULL AND h.kind='sale' AND a.kind='sale' AND a.data->>'window'=h.data->>'window'))
         ORDER BY a.occurred,a.data->>'network',(a.data->>'block')::bigint,
                  (a.data->>'index')::integer,a.identity LIMIT 5 FOR UPDATE OF a")
        .bind(s.live).bind(now).fetch_all(&mut *tx).await?;
    if rows.is_empty() {
        tx.commit().await?;
        return Ok(rows);
    }
    let Some(verified) = verified else {
        tx.commit().await?;
        return Ok(rows);
    };
    if !rows.iter().map(|e| &e.identity).eq(verified.iter()) {
        return Ok(Vec::new());
    }
    let batch = rows[0].batch.unwrap_or_else(Uuid::new_v4);
    let keys = rows.iter().map(|r| r.identity.as_str()).collect::<Vec<_>>();
    let n=sqlx::query("UPDATE credits.shop_activity SET state='reserved',batch=$1 WHERE live=$2 AND identity=ANY($3) AND state='pending'")
        .bind(batch).bind(s.live).bind(keys).execute(&mut *tx).await?;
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

pub(super) async fn finish(
    pool: &PgPool,
    live: bool,
    batch: Uuid,
    now: i64,
    outcome: Outcome,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    let mut ts = None;
    let state = match outcome {
        Outcome::Shadow => "shadow",
        Outcome::Sent(t) => {
            ts = Some(t);
            "sent"
        }
        Outcome::Refused(delay) => {
            let until = now.saturating_add(delay);
            sqlx::query("UPDATE credits.shop_activity_progress SET position=greatest(position,$2) WHERE live=$1 AND source='send'")
                .bind(live).bind(until).execute(&mut *tx).await?;
            "pending"
        }
        Outcome::Rejected => "rejected",
        Outcome::Uncertain => "uncertain",
    };
    sqlx::query(
        "UPDATE credits.shop_activity SET state=$2,slack_ts=$3 WHERE batch=$1 AND state='reserved'",
    )
    .bind(batch)
    .bind(state)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if !matches!(state, "sent" | "shadow") {
        tracing::warn!(state, "Shop activity delivery outcome")
    }
    Ok(())
}

pub(super) async fn dispatch(pool: &PgPool, s: &Settings, http: &Outbound) -> Result<usize> {
    let now = Utc::now().timestamp();
    let mut verified = Vec::new();
    for row in reserve(pool, s, now, None).await? {
        let valid = tokio::time::timeout(
            Duration::from_secs(3),
            super::chain::current(pool, s, http, &row),
        )
        .await;
        if matches!(valid, Ok(Ok(Some(false)))) {
            sqlx::query("UPDATE credits.shop_activity SET state='expired',data=CASE WHEN identity=$2 THEN data||'{\"orphan\":true}'::jsonb ELSE data END WHERE live=$1 AND state='pending' AND (identity=$2 OR batch=$3)")
               .bind(s.live).bind(&row.identity).bind(row.batch).execute(pool).await?;
            return Ok(0);
        }
        if !matches!(valid, Ok(Ok(Some(true)))) {
            tracing::warn!(
                network = row.field("network"),
                venue = row.field("venue"),
                "Shop batch awaiting canonical publication"
            );
            sqlx::query("UPDATE credits.shop_activity SET due=$3 WHERE live=$1 AND state='pending' AND (identity=$2 OR batch=$4)")
              .bind(s.live).bind(&row.identity).bind(now+60).bind(row.batch).execute(pool).await?;
            return Ok(0);
        }
        verified.push(row.identity);
    }
    if verified.is_empty() {
        return Ok(0);
    }
    let now = Utc::now().timestamp();
    let rows = reserve(pool, s, now, Some(&verified)).await?;
    let Some(head) = rows.first() else {
        return Ok(0);
    };
    let body = cards::render(s, &rows);
    for row in &rows {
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
        post(
            http,
            "https://slack.com/api/chat.postMessage",
            &s.token,
            body,
        )
        .await
    } else {
        Outcome::Shadow
    };
    finish(
        pool,
        s.live,
        head.batch.expect("reserved batch"),
        Utc::now().timestamp(),
        outcome,
    )
    .await?;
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
