//! Wallet flags over Postgres notifications. The `credits.wallet_flags`
//! channel carries `{action: "flag", addresses, source, ip}` (the
//! events-notifier's `/flag` body) or `{action: "unflag", address}`; one
//! leased listener per fleet applies them to `credits.wallet_flags` through
//! the admin store, audited as the HTTP admin's flag is, where the node's
//! writes are (`OPS_WRITES_ENABLED`). A notification reaches the listeners
//! connected when it commits: one raised while none is up is not applied,
//! and a lost connection is reconnected by the listener, the gap's
//! notifications gone. Each write checks the lease's fence: a listener whose
//! lease another process took is still subscribed until it notices, and would
//! apply every notification a second time, a flag possibly after the unflag
//! that followed it. A refusal drops the subscription. The job backs off and
//! returns to standby. Notifications committed between the new holder's claim
//! and its `LISTEN` can still be lost.

use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgListener;
use tokio_util::sync::CancellationToken;

use super::admin::{FlagBody, normalize_address};
use super::errors::ApiError;
use super::store::Credits;
use crate::jobs::{Fence, Jobs};

pub const CHANNEL: &str = "credits.wallet_flags";
/// The audit actor of a notified flag or unflag.
pub const ACTOR: &str = "pg:credits.wallet_flags";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Notification {
    Flag(FlagBody),
    Unflag { address: String },
}

/// The `credits-wallet-flags` job; stood down without writes.
pub fn spawn(jobs: &Jobs, credits: Credits, writes_enabled: bool) {
    if !writes_enabled {
        tracing::info!("OPS_WRITES_ENABLED=false: the wallet flags listener stands down");
        return;
    }
    jobs.spawn_leased("credits-wallet-flags", move |ctx| {
        let credits = credits.clone();
        async move {
            let listener = subscribe(&credits.pool).await?;
            let fence = ctx.fence().cloned();
            run_fenced(&credits, listener, ctx.cancel, fence.as_ref()).await
        }
    });
}

/// A connection subscribed to the channel.
pub async fn subscribe(pool: &PgPool) -> sqlx::Result<PgListener> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(CHANNEL).await?;
    Ok(listener)
}

/// Applies every notification until `cancel`; `Err` when the connection is lost for good.
pub async fn run(
    credits: &Credits,
    listener: PgListener,
    cancel: CancellationToken,
) -> anyhow::Result<()> {
    run_fenced(credits, listener, cancel, None).await
}

/// A refused write ends this subscription with an error so the leased job retries.
pub async fn run_fenced(
    credits: &Credits,
    mut listener: PgListener,
    cancel: CancellationToken,
    fence: Option<&Fence>,
) -> anyhow::Result<()> {
    tracing::info!(channel = CHANNEL, "wallet flags listener up");
    loop {
        let notification = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            notification = listener.recv() => notification?,
        };
        let mut delay = Duration::from_millis(250);
        loop {
            match apply_fenced(credits, notification.payload(), fence).await {
                Ok(()) => break,
                Err(ApiError::Conflict(refused)) if fence.is_some() => {
                    anyhow::bail!("wallet flags: lease taken: {refused}");
                }
                Err(ApiError::Database(error)) if retryable(&error) => {
                    tracing::warn!(?error, ?delay, "wallet flags: retrying notification");
                    tokio::select! {
                        _ = cancel.cancelled() => return Ok(()),
                        _ = tokio::time::sleep(delay) => {}
                    }
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
                Err(error) => {
                    tracing::warn!(?error, "wallet flags: notification not applied");
                    break;
                }
            }
        }
    }
}

// Retry only failures known to precede acquisition or abort the transaction.
// A disconnect during commit has an ambiguous outcome and replay could duplicate audit entries.
fn retryable(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Database(error) => {
            matches!(
                error.code().as_deref(),
                Some("40001" | "40P01" | "55P03" | "57014")
            )
        }
        _ => false,
    }
}

/// One notification's write; a payload the admin would refuse is refused.
pub async fn apply(credits: &Credits, payload: &str) -> Result<(), ApiError> {
    apply_fenced(credits, payload, None).await
}

/// [`apply`], committed only while `fence` is the lease's latest claim.
pub async fn apply_fenced(
    credits: &Credits,
    payload: &str,
    fence: Option<&Fence>,
) -> Result<(), ApiError> {
    let notification: Notification = serde_json::from_str(payload)
        .map_err(|error| ApiError::bad_request(format!("payload: {error}")))?;
    match notification {
        Notification::Flag(body) => {
            let flag = body.validate()?;
            credits
                .admin_flag_wallets_fenced(
                    &flag.addresses,
                    &flag.source,
                    flag.ip.as_deref(),
                    ACTOR,
                    &flag.detail(),
                    fence,
                )
                .await
        }
        Notification::Unflag { address } => {
            let address = normalize_address(&address)?;
            credits
                .admin_unflag_wallet_fenced(&address, ACTOR, &json!({ "address": address }), fence)
                .await
                .map(drop)
        }
    }
}
