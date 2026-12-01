//! One per-serve subscription for committed world/scene authority hints.
//! The callbacks only queue bounded local work; periodic domain recovery is required.
use std::sync::Arc;

use sqlx::PgPool;

use crate::{comms, jobs, worlds};

pub(super) fn spawn(
    jobs: &jobs::Jobs,
    pool: &PgPool,
    comms: &Arc<comms::gatekeeper::CommsState>,
    host: Option<Arc<worlds::scene_state::SceneHostState>>,
) {
    if !comms.livekit.configured && host.is_none() {
        return;
    }
    // A listener owns one checkout for its lifetime. Pool-one installations use
    // mandatory polling so the subscription cannot occupy their only SQL slot.
    if pool.options().get_max_connections() < 2 {
        tracing::info!(
            "authority subscription disabled for a single-connection pool; periodic recovery remains active"
        );
        return;
    }
    let (pool, comms) = (pool.clone(), comms.clone());
    jobs.spawn("world-authority-listener", move |ctx| async move {
        let wake = |payload: String| {
            comms.authority_changed(&payload);
            if let Some(host) = &host {
                host.authority_changed();
            }
            std::future::ready(())
        };
        tokio::select! {
            _ = ctx.cancel.cancelled() => {},
            _ = comms::gatekeeper::streaming::listen_authority_changes(&pool, wake) => {},
        }
        Ok(())
    });
}
