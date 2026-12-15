//! Finalized Shop activity. The sender consumes committed history independently
//! of the folds. No production transport is constructed in shadow mode.
mod cards;
mod chain;
mod delivery;
mod ledger;
pub(super) use ledger::{activity_owns, missing_epoch, terminal};
#[cfg(test)]
mod tests;

use super::alerts;
use crate::http::Outbound;
use crate::jobs::{JobContext, Jobs, PeriodicCfg};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use std::{sync::Arc, time::Duration};

const FRESH: i64 = 900;
const FINANCIAL_WINDOW: i64 = 24 * 60 * 60;
const FINANCIAL: [&str; 5] = [
    alerts::PACK_CREDITED,
    alerts::PACK_REVERSED,
    "dispute_won",
    alerts::REPEATED_EXPIRY,
    "daily_financial",
];
const DEADLINE_REASON: &str = "Financial delivery window elapsed (24h)";
const JOB: &str = "shop-activity";

pub struct Settings {
    pub(super) live: bool,
    activation: i64,
    window: i64,
    site: String,
    channels: [String; 2],
    token: String,
    #[cfg(test)]
    test_endpoint: Option<String>,
    endpoints: [String; 2],
    manager: Option<String>,
}

impl Settings {
    // A superseded replica may retain its periodic lease until shutdown.
    // It must never hold the next epoch's lease.
    pub(super) fn job_name(&self, name: &str) -> String {
        if self.live {
            format!("{name}-{}", self.activation)
        } else {
            name.to_owned()
        }
    }

    pub(super) fn owns(&self, epoch: i64) -> bool {
        self.live && self.activation == epoch
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Validate the deployment's independent inputs once at startup"
    )]
    pub fn load(
        mode: &str,
        activation: i64,
        window: i64,
        origin: Option<String>,
        activity: Option<String>,
        ops: Option<String>,
        secret: Option<&str>,
        endpoints: [Option<String>; 2],
        manager: Option<String>,
    ) -> Result<Option<Arc<Self>>> {
        if mode == "off" {
            return Ok(None);
        }
        let live = mode == "live";
        ensure!(
            !live || activation > 0,
            "live Shop delivery requires SHOP_SLACK_ACTIVATED_AT"
        );
        ensure!(live || mode == "shadow", "invalid SHOP_SLACK_MODE");
        ensure!(
            (1..FRESH).contains(&window),
            "SHOP_SLACK_WINDOW_SECS must be between 1 and 899"
        );
        let url = url::Url::parse(
            origin
                .as_deref()
                .context("missing SHOP_SLACK_SITES_ORIGIN")?,
        )?;
        ensure!(
            url.scheme() == "https"
                && url.has_host()
                && url.path() == "/"
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "expected an HTTPS Sites origin"
        );
        let [eth, poly] = endpoints;
        let endpoints = [
            eth.context("Shop activity needs Ethereum RPC")?,
            poly.context("Shop activity needs Polygon RPC")?,
        ];
        let channels = [activity.unwrap_or_default(), ops.unwrap_or_default()];
        let manager = manager
            .map(|m| super::usage::normalize_address(&m).context("invalid Credits manager"))
            .transpose()?;
        ensure!(
            manager.is_some(),
            "Shop activity requires a Credits manager"
        );
        let token = if live {
            ensure!(
                channels[0] != channels[1]
                    && channels.iter().all(|s| s.starts_with(['C', 'G'])
                        && s.len() >= 6
                        && s.bytes()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())),
                "expected two distinct Shop Slack channel IDs"
            );
            let secret = secret.context("missing SHOP_SLACK_BOT_TOKEN_FILE")?.trim();
            ensure!(
                !secret.is_empty() && secret.bytes().all(|c| c.is_ascii_graphic()),
                "invalid Shop Slack token file"
            );
            secret.to_owned()
        } else {
            String::new()
        };
        Ok(Some(Arc::new(Self {
            live,
            activation: if live { activation } else { 0 },
            window,
            site: url.origin().ascii_serialization(),
            channels,
            token,
            #[cfg(test)]
            test_endpoint: None,
            endpoints,
            manager,
        })))
    }
}

pub(super) async fn handoff(pool: &PgPool, s: &Settings, now: i64) -> Result<i64> {
    ledger::start(pool, true, now, s.activation).await
}

#[derive(FromRow, Clone, Debug)]
struct Event {
    identity: String,
    kind: String,
    occurred: i64,
    due: i64,
    data: Value,
    batch: Option<uuid::Uuid>,
}

impl Event {
    fn lifetime(&self) -> i64 {
        if FINANCIAL.contains(&self.kind.as_str()) {
            FINANCIAL_WINDOW
        } else {
            FRESH
        }
    }
    fn sale(&self) -> bool {
        self.kind == "sale"
    }
    fn private(&self) -> bool {
        !self.sale()
            && !matches!(
                self.kind.as_str(),
                "collection" | "daily_summary" | "pack_credited"
            )
    }
    fn field(&self, key: &str) -> &str {
        self.data[key].as_str().unwrap_or_default()
    }
    fn wallet(&self) -> Option<String> {
        super::usage::normalize_address(self.field("address"))
    }
}

async fn admit(pool: &PgPool, s: &Settings, e: &Event) -> Result<()> {
    let mut tx = pool.begin().await?;
    ledger::fence(&mut tx, s).await?;
    let changed = admit_in(&mut tx, s, e).await?;
    tx.commit().await?;
    if changed {
        decorate(pool, s, e);
    }
    Ok(())
}

fn decorate(pool: &PgPool, s: &Settings, e: &Event) {
    if Utc::now().timestamp() - e.occurred < e.lifetime()
        && let Some(address) = e.wallet()
    {
        cards::decorate(pool.clone(), s.live, e.identity.clone(), address);
    }
}

async fn clear_displaced(conn: &mut sqlx::PgConnection, s: &Settings, e: &Event) -> Result<()> {
    sqlx::query("UPDATE credits.shop_activity SET canonical=NULL
                WHERE live=$1 AND epoch=$2 AND kind='sale' AND identity<>$3
                  AND data->>'network'=$4 AND data->>'hash'=$5
                  AND canonical->'block'=$6::jsonb->'block' AND canonical->'index'=$6::jsonb->'index'")
                .bind(s.live).bind(s.activation).bind(&e.identity).bind(e.field("network"))
                .bind(e.field("hash")).bind(&e.data).execute(&mut *conn).await?;
    Ok(())
}

async fn admit_in(conn: &mut sqlx::PgConnection, s: &Settings, e: &Event) -> Result<bool> {
    let now = Utc::now().timestamp();
    let age = now - e.occurred;
    let stale = age >= e.lifetime();
    let missed =
        stale && e.lifetime() == FINANCIAL_WINDOW && !(s.live && e.data["legacyDelivered"] == true);
    let mut overdue;
    let data = if missed {
        overdue = e.data.clone();
        overdue["terminalReason"] = serde_json::json!(DEADLINE_REASON);
        &overdue
    } else {
        &e.data
    };
    let lane = e.field("sourceKind");
    if e.sale() && e.data["eventDigest"].is_string() {
        let mismatch: Option<bool> = sqlx::query_scalar(
            "SELECT data?'eventDigest' AND
              (data->>'eventDigest'<>$4 OR (data->>'executionId') IS DISTINCT FROM $5)
              FROM credits.shop_activity WHERE live=$1 AND epoch=$2 AND identity=$3 FOR UPDATE",
        )
        .bind(s.live)
        .bind(s.activation)
        .bind(&e.identity)
        .bind(e.field("eventDigest"))
        .bind(e.data["executionId"].as_str())
        .fetch_optional(&mut *conn)
        .await?;
        if mismatch == Some(true) {
            sqlx::query("UPDATE credits.shop_activity SET canonical=NULL WHERE live=$1 AND epoch=$2 AND identity=$3 AND canonical IS NOT NULL")
                .bind(s.live).bind(s.activation).bind(&e.identity).execute(&mut *conn).await?;
            clear_displaced(conn, s, e).await?;
            return Ok(false);
        }
    }
    // Observation flags are independent of the frozen presentation. A
    // later lane can close the overlap without reopening a delivery.
    let row=sqlx::query("INSERT INTO credits.shop_activity AS a
        (identity,live,kind,occurred,due,data,state,observed,epoch,saw_sale,saw_raw,canonical,canonical_time)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,
            CASE WHEN $6::jsonb?'block' THEN jsonb_build_object('block',$6::jsonb->'block','index',$6::jsonb->'index','blockHash',$6::jsonb->'blockHash','generation',$6::jsonb->'generation','rawRevision',$6::jsonb->'rawRevision','sourceKind',$6::jsonb->'sourceKind','funding',$6::jsonb->'funding','blockTime',$4::bigint) END,$4)
        ON CONFLICT (live,identity) DO UPDATE SET
          canonical=excluded.canonical, canonical_time=excluded.canonical_time,
          due=CASE WHEN a.kind='sale' AND a.state='pending' AND a.batch IS NULL AND (a.canonical IS NULL OR a.canonical?'pendingHeader')
                    AND excluded.canonical IS NOT NULL THEN least(a.due,$8) ELSE a.due END,
          saw_sale=a.saw_sale OR excluded.saw_sale, saw_raw=a.saw_raw OR excluded.saw_raw,
          data=CASE WHEN a.state='pending' AND a.batch IS NULL AND a.data->>'sourceKind'='raw' AND excluded.data->>'sourceKind' IN ('sale','both')
             THEN excluded.data||jsonb_build_object('sourceKind','both','window',a.data->'window','width',a.data->'width')
             WHEN a.state='pending' AND a.batch IS NULL AND a.kind='sale'
               AND (jsonb_typeof(a.canonical->'funding')='object' OR jsonb_typeof(excluded.canonical->'funding')='object'
                    OR a.data->>'method' IN ('Credits','Credits + MANA'))
               AND (a.canonical->'block' IS DISTINCT FROM excluded.canonical->'block'
                    OR a.canonical->'blockHash' IS DISTINCT FROM excluded.canonical->'blockHash'
                    OR a.canonical->'funding' IS DISTINCT FROM excluded.canonical->'funding')
             THEN (a.data - ARRAY['address','profile','method','payment','funding'])
                 || jsonb_strip_nulls(jsonb_build_object('address',excluded.data->'address',
                    'method',excluded.data->'method','payment',excluded.data->'payment','funding',excluded.data->'funding'))
             ELSE a.data END
          WHERE a.epoch=excluded.epoch AND
              (a.data->>'eventDigest') IS NOT DISTINCT FROM (excluded.data->>'eventDigest') AND
              ((excluded.canonical IS NOT NULL AND (a.canonical IS DISTINCT FROM excluded.canonical OR a.canonical_time IS DISTINCT FROM excluded.canonical_time))
               OR (a.data->>'sourceKind'='raw' AND excluded.data->>'sourceKind' IN ('sale','both'))
               OR (NOT a.saw_sale AND excluded.saw_sale) OR (NOT a.saw_raw AND excluded.saw_raw))")
        .bind(&e.identity).bind(s.live).bind(&e.kind).bind(e.occurred)
        .bind(e.due.min(e.occurred+e.lifetime()-30)).bind(data)
        .bind(if s.live && e.data["legacyDelivered"]==true {"sent"} else if stale{"expired"}else{"pending"}).bind(now).bind(s.activation)
        .bind(matches!(lane,"sale"|"both") || e.data["trackedBoth"]==true)
        .bind(matches!(lane,"raw"|"both") || e.data["trackedBoth"]==true)
        .execute(&mut *conn).await?;
    if row.rows_affected() == 1 {
        if missed {
            tracing::warn!(
                live = s.live,
                kind = e.kind,
                occurred = e.occurred,
                reason = DEADLINE_REASON,
                "Shop financial notice expired at intake"
            );
        }
        // A re-included receipt can occupy an old sibling's global log
        // position. Only the proven receipt ordinal owns that location.
        if e.sale() && e.data["block"].is_number() {
            clear_displaced(conn, s, e).await?;
        }
        tracing::info!(
            live = s.live,
            kind = e.kind,
            network = e.field("network"),
            venue = e.field("venue"),
            source = e.field("sourceKind"),
            age,
            stale,
            "Shop activity intake"
        );
    }
    Ok(row.rows_affected() == 1)
}

async fn run_pass(pool: &PgPool, s: &Settings, http: &Outbound) -> Result<usize> {
    let at = Utc::now().timestamp();
    // The first pass of each mode starts at its own cutover, never
    // promoting shadow rows or rebuilding history after a restart.
    let start = tokio::time::timeout(
        Duration::from_secs(3),
        ledger::start(pool, s.live, at, s.activation),
    )
    .await??;
    let ledger = ledger::intake(pool, s, start, at).await;
    // Dispatch already due work before potentially slow receipt reconciliation.
    let sent = delivery::dispatch(pool, s, http).await?;
    for (i, net) in [
        crate::market::chain_walk::ChainNet::Ethereum,
        crate::market::chain_walk::ChainNet::Matic,
    ]
    .into_iter()
    .enumerate()
    {
        let rpc = crate::chain_index::rpc::Rpc::at(http, &s.endpoints[i]);
        if !matches!(
            tokio::time::timeout(
                Duration::from_secs(20),
                chain::scan(pool, s, net, &rpc, start)
            )
            .await,
            Ok(Ok(()))
        ) {
            tracing::warn!(network = net.db_name(), "Shop activity scan deferred");
        }
    }
    ledger?;
    Ok(sent)
}

pub(super) fn spawn(jobs: &Jobs, pool: PgPool, http: Outbound, settings: Arc<Settings>) {
    jobs.spawn_periodic_leased(
        settings.job_name(JOB),
        PeriodicCfg::every(Duration::from_secs(10)).with_error_backoff(Duration::from_secs(30)),
        move |ctx: JobContext| {
            let (pool, http, s) = (pool.clone(), http.clone(), settings.clone());
            async move {
                let sent = run_pass(&pool, &s, &http).await?;
                ctx.progress(format!("Shop activity batches {sent}, live {}", s.live));
                Ok(())
            }
        },
    );
}
