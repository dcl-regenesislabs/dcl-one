//! Finalized Shop activity. The sender consumes committed history independently
//! of the folds. No production transport is constructed in shadow mode.
mod cards;
mod chain;
mod delivery;
mod ledger;
#[cfg(test)]
mod tests;

use super::alerts;
use crate::http::Outbound;
use crate::jobs::{JobContext, Jobs, PeriodicCfg};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::Value;
use sqlx::{FromRow, PgPool};
use std::{path::Path, sync::Arc, time::Duration};

const FRESH: i64 = 900;
const JOB: &str = "shop-activity";

pub struct Settings {
    pub(super) live: bool,
    activation: i64,
    window: i64,
    site: String,
    channels: [String; 2],
    token: String,
    endpoints: [String; 2],
    manager: Option<String>,
}

impl Settings {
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
        file: Option<&Path>,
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
            let secret =
                std::fs::read_to_string(file.context("missing SHOP_SLACK_BOT_TOKEN_FILE")?)
                    .context("cannot read Shop bot token file")?;
            let secret = secret.trim();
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
            activation,
            window,
            site: url.origin().ascii_serialization(),
            channels,
            token,
            endpoints,
            manager,
        })))
    }
}

pub(super) async fn handoff(pool: &PgPool, s: &Settings, now: i64) -> Result<i64> {
    ledger::start(pool, true, now, s.activation).await
}

pub(super) fn migrated(kind: &str) -> bool {
    matches!(
        kind,
        alerts::PACK_CREDITED
            | alerts::PACK_REVERSED
            | alerts::PURCHASE_SETTLED
            | alerts::REPEATED_EXPIRY
            | super::daily_summary::DAILY_SUMMARY
            | "dispute_won"
    )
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
    let now = Utc::now().timestamp();
    let age = now - e.occurred;
    let stale = age >= FRESH;
    let row=sqlx::query("INSERT INTO credits.shop_activity(identity,live,kind,occurred,due,data,state,observed)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8)
        ON CONFLICT (live,identity) DO UPDATE SET data=excluded.data||jsonb_build_object(
            'sourceKind','both','window',credits.shop_activity.data->'window','width',credits.shop_activity.data->'width')
          WHERE credits.shop_activity.state='pending' AND credits.shop_activity.batch IS NULL
          AND credits.shop_activity.data->>'sourceKind'='raw' AND excluded.data->>'sourceKind' IN ('sale','both')")
        .bind(&e.identity).bind(s.live).bind(&e.kind).bind(e.occurred)
        .bind(e.due.min(e.occurred+FRESH-30)).bind(&e.data)
        .bind(if stale{"expired"}else{"pending"}).bind(now)
        .execute(pool).await?;
    if row.rows_affected() == 1 {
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
        if !stale && let Some(address) = e.wallet() {
            cards::decorate(pool.clone(), s.live, e.identity.clone(), address);
        }
    }
    Ok(())
}

pub(super) fn spawn(jobs: &Jobs, pool: PgPool, http: Outbound, settings: Arc<Settings>) {
    jobs.spawn_periodic_leased(
        JOB,
        PeriodicCfg::every(Duration::from_secs(10)).with_error_backoff(Duration::from_secs(30)),
        move |ctx: JobContext| {
            let (pool, http, s) = (pool.clone(), http.clone(), settings.clone());
            async move {
                let at = Utc::now().timestamp();
                // The first pass of each mode starts at its own cutover, never
                // promoting shadow rows or rebuilding history after a restart.
                let start = ledger::start(&pool, s.live, at, s.activation).await?;
                let ledger = ledger::intake(&pool, &s, start, at).await;
                // Dispatch already due work before potentially slow receipt reconciliation.
                chain::resolve(&pool, s.live).await?;
                let sent = delivery::dispatch(&pool, &s, &http).await?;
                for (i, net) in [
                    crate::market::chain_walk::ChainNet::Ethereum,
                    crate::market::chain_walk::ChainNet::Matic,
                ]
                .into_iter()
                .enumerate()
                {
                    let rpc = crate::chain_index::rpc::Rpc::at(&http, &s.endpoints[i]);
                    if !matches!(
                        tokio::time::timeout(
                            Duration::from_secs(20),
                            chain::scan(&pool, &s, net, &rpc, start)
                        )
                        .await,
                        Ok(Ok(()))
                    ) {
                        tracing::warn!(network = net.db_name(), "Shop activity scan deferred");
                    }
                }
                ctx.progress(format!("Shop activity batches {sent}, live {}", s.live));
                ledger?;
                Ok(())
            }
        },
    );
}
