use super::{Event, FRESH, Settings, admit, alerts};
use anyhow::Result;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

pub(super) async fn start(pool: &PgPool, live: bool, at: i64, activation: i64) -> Result<i64> {
    let mut tx = pool.begin().await?;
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
        anyhow::ensure!(
            activation >= epoch && activation <= at && activation > 0,
            "invalid activity activation"
        );
        if activation > epoch {
            anyhow::ensure!(
                activation >= at - FRESH,
                "stale activation for new Shop handoff"
            );
            sqlx::query("UPDATE credits.shop_activity_progress SET position=$1 WHERE live AND source IN ('start','epoch')")
                .bind(activation).execute(&mut *tx).await?;
            sqlx::query("DELETE FROM credits.shop_activity_progress WHERE live AND source NOT IN ('start','epoch','send')").execute(&mut *tx).await?;
            sqlx::query(
                "UPDATE credits.shop_activity SET state='expired' WHERE live AND state='pending'",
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

#[derive(FromRow)]
struct Fact {
    id: i64,
    kind: String,
    dedupe_key: String,
    payload: Value,
    created: i64,
    stripe_time: Option<i64>,
}

async fn episode(pool: &PgPool, data: &Value, start: i64) -> Result<Option<(String, i64, i64)>> {
    Ok(sqlx::query_as(include_str!("episode.sql"))
        .bind(data["address"].as_str())
        .bind(data["sourceItem"].as_str())
        .bind(start)
        .bind(alerts::REPEATED_EXPIRY_WINDOW_SECS)
        .bind(alerts::REPEATED_EXPIRY_ATTEMPTS)
        .bind(data["newest"].as_str())
        .fetch_optional(pool)
        .await?)
}

pub(super) async fn unresolved(pool: &PgPool, e: &Event) -> Result<bool> {
    let Some(start) = e.data["start"].as_i64() else {
        return Ok(false);
    };
    Ok(episode(pool, &e.data, start)
        .await?
        .is_some_and(|(first, _, _)| e.data["first"] == first))
}

pub(super) async fn recap(pool: &PgPool, live: bool, day: i64) -> Result<Value> {
    Ok(sqlx::query_scalar("WITH e AS MATERIALIZED (SELECT kind,data FROM credits.shop_activity
            WHERE live=$1 AND NOT data?'orphan' AND occurred >= $2 AND occurred < $2 + 86400::bigint),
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
        .bind(live).bind(day).fetch_one(pool).await?)
}

// The webhook's original event time is independent of retries and of the
// time its effects were committed. Read completed facts regardless of the
// legacy webhook's delivery status so a shadow comparison never claims it.
pub(super) async fn intake(pool: &PgPool, s: &Settings, start: i64, now: i64) -> Result<()> {
    let facts = sqlx::query_as::<_, Fact>(include_str!("ledger.sql"))
        .bind(start.max(now.div_euclid(86400) * 86400 - 86400))
        .bind(s.live)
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
        let mut data = fact.payload;
        let mut id = format!("{}:{}", fact.kind, fact.dedupe_key);
        let occurred = match fact.kind.as_str() {
            "daily_summary" => {
                let day = now.div_euclid(86400) * 86400 - 86400;
                let Some(closed) = chrono::DateTime::from_timestamp(day, 0) else {
                    continue;
                };
                let date = closed.format("%Y-%m-%d").to_string();
                if day < start || date != fact.dedupe_key {
                    continue;
                }
                data = recap(pool, s.live, day).await?;
                data["day"] = json!(date);
                fact.created
            }
            alerts::REPEATED_EXPIRY => {
                data["sourceItem"] = data["item"].clone();
                data["start"] = json!(start);
                let Some((first, expired, attempts)) = episode(pool, &data, start).await? else {
                    continue;
                };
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
        if occurred < start || occurred > now {
            continue;
        }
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
    sqlx::query("INSERT INTO credits.shop_activity_input(live,alert_id) SELECT $1,unnest($2::bigint[]) ON CONFLICT DO NOTHING")
        .bind(s.live).bind(processed).execute(pool).await?;
    Ok(())
}
