//! A won dispute (`charge.dispute.closed`, status `won`) through the Stripe
//! webhook: the purchase goes back to `paid` with the refund state it had
//! before the dispute, the wallet gets back exactly what the reversal took
//! from each bucket (never the shortfall the buyer had spent), once, however
//! the closure is redelivered or raced, and no later delivery of the same
//! dispute revokes again. Refunds before, during and after the dispute keep
//! their own accounting, and a win that reaches us before the dispute or
//! the payment leaves the purchase credited.

use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::SharedState;
use super::packs::PackRow;
use super::store::Credits;
use super::tests::{
    app, assert_reconciles, available, balances, deliver, scratch_wallet, unique, webhook_state,
};

async fn pool() -> Option<PgPool> {
    crate::db::scratch::pool(8).await
}

fn num(text: &str) -> f64 {
    text.parse().unwrap()
}

/// A 50-credit pack paid by card for 500 cents, credited by `payment_intent.succeeded`.
async fn buy(app: &Router, state: &SharedState, addr: &str, pi: &str) {
    insert_pending(state, addr, pi).await;
    let (status, out) = deliver(app, &paid(pi)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
}

async fn insert_pending(state: &SharedState, addr: &str, pi: &str) {
    let pack = PackRow {
        sku: "dispute-pack".into(),
        title: "Dispute".into(),
        credits: "50".into(),
        price_cents: 500,
        currency: "usd".into(),
        sort_order: 0,
    };
    state
        .credits
        .insert_pending_purchase(addr, &pack, pi)
        .await
        .unwrap();
}

fn paid(pi: &str) -> String {
    json!({ "id": unique("evt_dw_paid"), "type": "payment_intent.succeeded", "data": { "object": { "id": pi, "amount": 500, "currency": "usd" } } }).to_string()
}

fn dispute(kind: &str, dispute_id: &str, pi: &str, status: &str) -> String {
    json!({ "id": unique("evt_dw"), "type": kind, "data": { "object": { "id": dispute_id, "payment_intent": pi, "status": status, "amount": 500 } } }).to_string()
}

fn refunded(pi: &str, cumulative_cents: i64) -> String {
    json!({ "id": unique("evt_dw_refund"), "type": "charge.refunded", "data": { "object": { "payment_intent": pi, "amount_refunded": cumulative_cents } } }).to_string()
}

async fn ok(app: &Router, body: &str) -> Value {
    let (status, out) = deliver(app, body).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    out
}

/// `(status, refunded_cents, revoked_credits)` of the purchase.
async fn purchase(pool: &PgPool, pi: &str) -> (String, i64, f64) {
    let (status, refunded, revoked): (String, i64, String) = sqlx::query_as(
        "SELECT status, refunded_cents, revoked_credits::text FROM credits.purchases WHERE stripe_payment_intent = $1",
    )
    .bind(pi)
    .fetch_one(pool)
    .await
    .unwrap();
    (status, refunded, num(&revoked))
}

/// Earned credits claimed after the purchase, with their ledger row.
async fn claim_earned(pool: &PgPool, addr: &str, amount: &str) {
    sqlx::query(
        "UPDATE credits.wallets SET available = available + $2::numeric, \
                earned_available = earned_available + $2::numeric WHERE address = $1",
    )
    .bind(addr)
    .bind(amount)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO credits.ledger (address, kind, amount, bucket) VALUES ($1, 'claim', $2::numeric, 'earned')",
    )
    .bind(addr)
    .bind(amount)
    .execute(pool)
    .await
    .unwrap();
}

/// The `grant` rows a won dispute wrote, by bucket.
async fn restored_rows(pool: &PgPool, addr: &str) -> Vec<(String, f64)> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT l.bucket, l.amount::text FROM credits.ledger l \
         JOIN ops.admin_audit a ON a.id = l.admin_audit_id \
         WHERE l.address = $1 AND l.kind = 'grant' AND a.action = 'restore' ORDER BY l.bucket",
    )
    .bind(addr)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|(b, a)| (b, num(&a))).collect()
}

async fn cleanup(pool: &PgPool, addr: &str) {
    for sql in [
        "DELETE FROM credits.ledger WHERE address = $1",
        "DELETE FROM credits.purchase_receipts WHERE purchase_id IN (SELECT id FROM credits.purchases WHERE address = $1)",
        "DELETE FROM credits.purchases WHERE address = $1",
        "DELETE FROM credits.idempotency WHERE address = $1",
        "DELETE FROM ops.admin_audit WHERE domain = 'credits' AND target = $1",
        "DELETE FROM credits.wallets WHERE address = $1",
    ] {
        sqlx::query(sql).bind(addr).execute(pool).await.unwrap();
    }
}

/// The buyer spent part of the pack, then claimed earned credits: the
/// dispute takes everything left (paid and earned) and reports the spent
/// part as a shortfall. The win puts back each bucket exactly, once, even
/// when two closures race and a late `funds_withdrawn` of the same dispute
/// arrives after it.
#[tokio::test]
async fn a_won_dispute_restores_exactly_what_the_reversal_removed_once() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pi = unique("pi_dw_restore");
    let dp = unique("dp_restore");

    buy(&app, &state, &addr, &pi).await;
    Credits::new(pool.clone())
        .spend(&addr, "40", &unique("test:dw-spend"), None)
        .await
        .unwrap();
    claim_earned(&pool, &addr, "30").await;
    let (before, earned_before) = balances(&pool, &addr).await;
    assert_eq!((num(&before), num(&earned_before)), (40.0, 30.0));

    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    assert_eq!(purchase(&pool, &pi).await, ("disputed".into(), 500, 50.0));

    let (first, second) = (
        dispute("charge.dispute.closed", &dp, &pi, "won"),
        dispute("charge.dispute.closed", &dp, &pi, "won"),
    );
    let (a, b) = tokio::join!(deliver(&app, &first), deliver(&app, &second));
    assert_eq!((a.0, b.0), (StatusCode::OK, StatusCode::OK), "{a:?} {b:?}");
    let (after, earned_after) = balances(&pool, &addr).await;
    assert_eq!(
        (num(&after), num(&earned_after)),
        (40.0, 30.0),
        "each bucket gets back what left it; the 10 spent before the dispute are not added"
    );
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 0, 0.0));
    assert_eq!(
        restored_rows(&pool, &addr).await,
        vec![("earned".into(), 30.0), ("paid".into(), 10.0)],
        "one restoration, split by bucket"
    );

    assert_eq!(ok(&app, &first).await["detail"], json!("already processed"));
    ok(
        &app,
        &dispute("charge.dispute.funds_withdrawn", &dp, &pi, "won"),
    )
    .await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    assert_eq!(
        num(&available(&pool, &addr).await),
        40.0,
        "a late delivery of the won dispute revokes nothing"
    );
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 0, 0.0));
    assert_eq!(restored_rows(&pool, &addr).await.len(), 2);
    assert_reconciles(&pool, &addr, "after a won dispute").await;

    cleanup(&pool, &addr).await;
}

/// A refund before the dispute stays applied after the win, and a later
/// refund claws back only its own increment.
#[tokio::test]
async fn a_won_dispute_keeps_the_refund_before_it_and_the_one_after() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pi = unique("pi_dw_refund");
    let dp = unique("dp_refund");

    buy(&app, &state, &addr, &pi).await;
    ok(&app, &refunded(&pi, 100)).await;
    assert_eq!(num(&available(&pool, &addr).await), 40.0);
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);

    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    assert_eq!(num(&available(&pool, &addr).await), 40.0);
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 100, 10.0));

    ok(&app, &refunded(&pi, 200)).await;
    assert_eq!(num(&available(&pool, &addr).await), 30.0);
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 200, 20.0));
    assert_reconciles(&pool, &addr, "refunds around a won dispute").await;

    cleanup(&pool, &addr).await;
}

/// A refund delivered while the purchase was disputed is applied once the
/// win restores it, so the refunded money never becomes spendable.
#[tokio::test]
async fn a_refund_recorded_during_the_dispute_applies_after_the_win() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pi = unique("pi_dw_during");
    let dp = unique("dp_during");

    buy(&app, &state, &addr, &pi).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    ok(&app, &refunded(&pi, 100)).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);

    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    assert_eq!(num(&available(&pool, &addr).await), 40.0);
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 100, 10.0));
    assert_reconciles(&pool, &addr, "a refund during a won dispute").await;

    cleanup(&pool, &addr).await;
}

/// Stripe does not order deliveries: a win that arrives before the dispute
/// it closes, or before the payment settles, leaves the purchase credited.
/// Another dispute of the same payment still revokes.
#[tokio::test]
async fn a_win_delivered_early_leaves_the_purchase_credited() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());

    let addr = scratch_wallet().address;
    let pi = unique("pi_dw_early");
    let dp = unique("dp_early");
    buy(&app, &state, &addr, &pi).await;
    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    ok(
        &app,
        &dispute("charge.dispute.funds_withdrawn", &dp, &pi, "needs_response"),
    )
    .await;
    assert_eq!(num(&available(&pool, &addr).await), 50.0);
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 0, 0.0));
    let other = unique("dp_other");
    ok(
        &app,
        &dispute("charge.dispute.created", &other, &pi, "needs_response"),
    )
    .await;
    assert_eq!(
        num(&available(&pool, &addr).await),
        0.0,
        "the win covers its own dispute only"
    );
    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    assert_eq!(
        num(&available(&pool, &addr).await),
        0.0,
        "an old win cannot restore another dispute's revocation"
    );
    ok(&app, &dispute("charge.dispute.closed", &other, &pi, "won")).await;
    assert_eq!(num(&available(&pool, &addr).await), 50.0);
    cleanup(&pool, &addr).await;

    let pending = scratch_wallet().address;
    let pi = unique("pi_dw_pending");
    let dp = unique("dp_pending");
    insert_pending(&state, &pending, &pi).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    ok(&app, &paid(&pi)).await;
    assert_eq!(
        num(&available(&pool, &pending).await),
        50.0,
        "the grant does not apply a dispute already won"
    );
    assert_eq!(purchase(&pool, &pi).await, ("paid".into(), 0, 0.0));
    assert_reconciles(&pool, &pending, "a win before the payment").await;
    cleanup(&pool, &pending).await;
}

#[tokio::test]
async fn an_unrelated_early_win_does_not_cancel_a_pending_dispute() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pi = unique("pi_pending_identity");
    let won = unique("dp_won");
    let pending = unique("dp_unresolved");
    insert_pending(&state, &addr, &pi).await;
    ok(&app, &dispute("charge.dispute.closed", &won, &pi, "won")).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &pending, &pi, "needs_response"),
    )
    .await;
    ok(&app, &paid(&pi)).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    assert_eq!(purchase(&pool, &pi).await, ("disputed".into(), 500, 50.0));
    ok(&app, &dispute("charge.dispute.closed", &won, &pi, "won")).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    ok(
        &app,
        &dispute("charge.dispute.closed", &pending, &pi, "won"),
    )
    .await;
    assert_eq!(num(&available(&pool, &addr).await), 50.0);
    cleanup(&pool, &addr).await;
}

#[tokio::test]
async fn an_unknown_legacy_dispute_is_not_restored_by_an_unmatched_win() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;
    let pi = unique("pi_legacy_dispute");
    let dp = unique("dp_unidentified");
    insert_pending(&state, &addr, &pi).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &pi, "needs_response"),
    )
    .await;
    sqlx::query("UPDATE credits.payment_reversals SET dispute_id = NULL WHERE payment_intent = $1")
        .bind(&pi)
        .execute(&pool)
        .await
        .unwrap();
    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    ok(&app, &paid(&pi)).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    ok(&app, &dispute("charge.dispute.closed", &dp, &pi, "won")).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    cleanup(&pool, &addr).await;
}

/// A lost dispute keeps its reversal; a closed inquiry revoked nothing and
/// restores nothing.
#[tokio::test]
async fn a_lost_dispute_or_a_closed_inquiry_restores_nothing() {
    let Some(pool) = pool().await else { return };
    let state = webhook_state(&pool);
    let app = app(state.clone());
    let addr = scratch_wallet().address;

    let lost = unique("pi_dw_lost");
    let dp = unique("dp_lost");
    buy(&app, &state, &addr, &lost).await;
    ok(
        &app,
        &dispute("charge.dispute.created", &dp, &lost, "needs_response"),
    )
    .await;
    ok(&app, &dispute("charge.dispute.closed", &dp, &lost, "lost")).await;
    assert_eq!(num(&available(&pool, &addr).await), 0.0);
    assert_eq!(purchase(&pool, &lost).await, ("disputed".into(), 500, 50.0));

    let inquiry = unique("pi_dw_inquiry");
    let dp = unique("dp_inquiry");
    buy(&app, &state, &addr, &inquiry).await;
    ok(
        &app,
        &dispute(
            "charge.dispute.created",
            &dp,
            &inquiry,
            "warning_needs_response",
        ),
    )
    .await;
    ok(
        &app,
        &dispute("charge.dispute.closed", &dp, &inquiry, "warning_closed"),
    )
    .await;
    assert_eq!(num(&available(&pool, &addr).await), 50.0);
    assert_eq!(purchase(&pool, &inquiry).await, ("paid".into(), 0, 0.0));
    assert!(restored_rows(&pool, &addr).await.is_empty());
    assert_reconciles(&pool, &addr, "lost and inquiry").await;

    cleanup(&pool, &addr).await;
}
