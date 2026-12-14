//! Repairs missed incoming calls on the replica holding each private subscription.
use super::{
    context::Context, db::INCOMING_PRIVATE_CALL, drpc::stream_protocol::DeliveryGuard,
    proto::v2::*, pubsub::RingClaim,
};
use crate::comms::gatekeeper::bus::NatsBus;
use crate::metrics::PRIVATE_RING_RECOVERY_MISSES;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, Semaphore};
use uuid::Uuid;

const PAGE: usize = 256;
const PAGE_DELAY: Duration = Duration::from_millis(25);
pub(super) const CATCH_UP_COOLDOWN: Duration = Duration::from_secs(1);
const SQL_DEADLINE: Duration = Duration::from_secs(1);

async fn recovery_read<T>(
    stage: &'static str,
    read: impl Future<Output = sqlx::Result<T>>,
) -> Option<T> {
    let reason = match tokio::time::timeout(SQL_DEADLINE, read).await {
        Ok(Ok(value)) => return Some(value),
        Err(_) | Ok(Err(sqlx::Error::PoolTimedOut)) => "timeout",
        Ok(Err(_)) => "error",
    };
    PRIVATE_RING_RECOVERY_MISSES
        .handle([reason, stage])
        .increment(1);
    None
}

pub(super) fn recovery_window(ctx: &Context) -> Duration {
    let lifetime_ms = ctx.voice_settings().private_voice_chat_expiration_ms;
    Duration::from_millis(u64::try_from(lifetime_ms).unwrap_or_default())
}

pub(super) async fn reconcile(ctx: &Context, bus: &dyn NatsBus, catch_up: &Notify) {
    let window = recovery_window(ctx);
    let Some(budget) = ctx.pubsub().ring_budget().filter(|_| !window.is_zero()) else {
        // The other Social fanout branches keep running while recovery is disabled.
        return std::future::pending().await;
    };
    loop {
        catch_up.notified().await;
        // A readiness revision can finish on the same connection without
        // another restoration notice. Keep this pass for the call lifetime.
        if tokio::time::timeout(window, recover_subscriptions(ctx, bus, budget))
            .await
            .is_err()
        {
            PRIVATE_RING_RECOVERY_MISSES
                .handle(["timeout", "pass"])
                .increment(1);
        }
        // A burst during a pass leaves at most one more pass waiting.
        tokio::time::sleep(CATCH_UP_COOLDOWN).await;
    }
}

async fn recover_subscriptions(ctx: &Context, bus: &dyn NatsBus, budget: &Semaphore) {
    let through = ctx.pubsub().last_private_subscription();
    let mut after = 0;
    loop {
        let page = ctx.pubsub().private_subscription_page(after, through, PAGE);
        let Some((last, _)) = page.last() else { return };
        let next = (page.len() == PAGE && *last < through).then_some(*last);
        super::fanout::wait_for_ready(bus).await;
        let addresses: Vec<_> = page.iter().map(|(_, sub)| sub.address.as_str()).collect();
        let query = sqlx::query_as::<_, (Uuid, String, String)>(sqlx::AssertSqlSafe(format!(
            "SELECT DISTINCT ON (callee_address) id, caller_address, callee_address
             FROM social.private_voice_chats c WHERE callee_address = ANY($1) AND {INCOMING_PRIVATE_CALL}
             ORDER BY callee_address, created_at DESC, id"
        )))
        .bind(&addresses)
        .bind(ctx.voice_settings().private_voice_chat_expiration_ms)
        .fetch_all(ctx.db().pool());
        let read = async {
            let _slot = budget.acquire().await.expect("ring budget stays open");
            if bus.is_ready() {
                query.await.map(Some)
            } else {
                Ok(None)
            }
        };
        let result = recovery_read("page", read).await;
        if matches!(result, Some(None)) || !bus.is_ready() {
            // Retry the same registration page after the ready fence returns.
            continue;
        }
        if let Some(Some(calls)) = result {
            let calls: HashMap<_, _> = calls
                .into_iter()
                .map(|(id, caller, callee)| {
                    (
                        callee,
                        PrivateVoiceChatUpdate {
                            call_id: id.to_string(),
                            caller: Some(User { address: caller }),
                            status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
                            ..Default::default()
                        },
                    )
                })
                .collect();
            for (_, subscription) in page {
                if let Some(update) = calls.get(&subscription.address) {
                    subscription.recover(update);
                }
            }
        }
        let Some(next) = next else { return };
        after = next;
        tokio::time::sleep(PAGE_DELAY).await;
    }
}

/// A busy or failed SQL check skips this ring without scheduling a retry.
/// After the writer releases its reservation, a local broker restore or a
/// peer's catch-up hint can offer the call again while it is still pending.
pub(super) fn delivery_guard(
    ctx: &Context,
    callee: &str,
    update: &PrivateVoiceChatUpdate,
    claim: &Arc<RingClaim>,
) -> DeliveryGuard {
    let ctx = ctx.clone();
    let callee = callee.to_lowercase();
    let id = Uuid::parse_str(&update.call_id).expect("guarded call id");
    let claim = claim.clone();
    Arc::new(move || {
        let ctx = ctx.clone();
        let callee = callee.clone();
        let claim = claim.clone();
        Box::pin(async move {
            Ok(
                recovery_read("guard", claim_pending(&ctx, &callee, id, &claim))
                    .await
                    .unwrap_or(false),
            )
        })
    })
}

async fn claim_pending(
    ctx: &Context,
    callee: &str,
    id: Uuid,
    claim: &RingClaim,
) -> sqlx::Result<bool> {
    if !claim.is_current() {
        return Ok(false);
    }
    let Some(budget) = ctx.pubsub().ring_budget() else {
        return Ok(false);
    };
    let _slot = budget.acquire().await.expect("ring budget stays open");
    let mut tx = ctx.db().pool().begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    let locked: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM social.private_voice_chats WHERE id=$1 AND callee_address=$2 FOR SHARE SKIP LOCKED",
    ).bind(id).bind(callee).fetch_optional(&mut *tx).await?;
    // A fresh statement sees accepts and blocks committed since the page was read.
    let pending = locked.is_some()
        && sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(format!(
            "SELECT EXISTS(SELECT 1 FROM social.private_voice_chats c WHERE c.id=$1 AND {INCOMING_PRIVATE_CALL})"
        )))
        .bind(id)
        .bind(ctx.voice_settings().private_voice_chat_expiration_ms)
        .fetch_one(&mut *tx)
        .await?;
    if !pending {
        PRIVATE_RING_RECOVERY_MISSES
            .handle(["not_pending", "guard"])
            .increment(1);
        return Ok(false);
    }
    // Record the local handoff under the same row lock as end, reject and accept.
    // Dropping the read-only transaction releases its lock without awaiting socket I/O.
    Ok(claim.deliver())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::comms::gatekeeper::{bus::InProcessBus, voice::rooms::NoVoiceRuntime};
    use crate::rpc::{State, pubsub::SocialEvent};

    #[tokio::test(start_paused = true)]
    async fn zero_lifetime_keeps_fanout_running_without_counting_a_miss() {
        let recorder = dcl_metrics::PrometheusBuilder::new().build_recorder();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let state = State::new(
            crate::rpc::tests::closed_pool(),
            crate::rpc::Settings {
                private_voice_chat_expiration_ms: 0,
                ..Default::default()
            },
            None,
            Arc::new(NoVoiceRuntime),
        );
        let pubsub = state.ctx.pubsub();
        pubsub.enable_ring_recovery(1);
        let _stream = pubsub.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let _held = pubsub.ring_budget().unwrap().acquire().await.unwrap();
        let bus = InProcessBus::default();
        let catch_up = Notify::new();
        catch_up.notify_one();
        tokio::select! {
            () = reconcile(&state.ctx, &bus, &catch_up) => panic!("reconciler stopped fanout"),
            () = tokio::time::sleep(SQL_DEADLINE) => {}
        }
        assert!(
            !recorder
                .handle()
                .render()
                .contains("social_private_ring_recovery_misses_total{")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_counts_deadlines_and_read_failures_at_their_stage() {
        let recorder = dcl_metrics::Registry::new(&[crate::SERVICE_FAMILIES])
            .unwrap()
            .build_recorder(dcl_metrics::PrometheusBuilder::new())
            .unwrap();
        let _recording = dcl_metrics::set_default_local_recorder(&recorder);
        let pool = crate::rpc::tests::closed_pool();
        pool.close().await;
        let state = State::new(
            pool,
            crate::rpc::Settings {
                private_voice_chat_expiration_ms: 20,
                ..Default::default()
            },
            None,
            Arc::new(NoVoiceRuntime),
        );
        let ctx = &state.ctx;
        let pubsub = ctx.pubsub();
        pubsub.enable_ring_recovery(1);
        let mut stream = pubsub.subscribe_updates::<PrivateVoiceChatUpdate>("callee");
        let _other = pubsub.subscribe_updates::<PrivateVoiceChatUpdate>("other");
        let page = pubsub.private_subscription_page(0, pubsub.last_private_subscription(), PAGE);
        let update = PrivateVoiceChatUpdate {
            call_id: Uuid::new_v4().to_string(),
            status: PrivateVoiceChatStatus::VoiceChatRequested as i32,
            ..Default::default()
        };
        page[0].1.recover(&update);
        let event = stream.recv().await.unwrap();
        let SocialEvent::PendingPrivateRing(_, claim) = &*event else {
            panic!("guarded ring")
        };
        let guard = delivery_guard(ctx, "callee", &update, claim);
        let budget = pubsub.ring_budget().unwrap();
        let bus = InProcessBus::default();
        let check = async || {
            recover_subscriptions(ctx, &bus, budget).await;
            assert!(!guard().await.unwrap());
        };
        let held = budget.acquire().await.unwrap();
        let catch_up = Notify::new();
        catch_up.notify_one();
        tokio::select! {
            () = reconcile(ctx, &bus, &catch_up) => panic!("reconciler stopped"),
            () = tokio::time::sleep(recovery_window(ctx) + Duration::from_millis(1)) => {}
        }
        check().await;
        drop(held);
        check().await;

        let scrape = recorder.handle().render();
        let name = "social_private_ring_recovery_misses_total";
        assert!(
            scrape.contains(
                r#"social_private_ring_recovery_misses_total{reason="timeout",stage="pass"} 1"#
            ),
            "{scrape}"
        );
        for stage in ["page", "guard"] {
            for reason in ["timeout", "error"] {
                let expected = format!(r#"{name}{{reason="{reason}",stage="{stage}"}} 1"#);
                assert!(scrape.lines().any(|line| line == expected), "{scrape}");
            }
        }
    }
}
