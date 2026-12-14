-- Fail closed: EXPIRED is not proof of released liability. Upstream also
-- checks the active squid deployment's head and indexed consumption, which
-- this snapshot cannot establish. Age alone never releases a hold here.
SELECT 'intent:' || i.id::text AS ref, i.status AS state
FROM usd_purchase_intents i
WHERE i.status IN ('PENDING', 'EXPIRED')
UNION ALL
SELECT 'order:' || o.id::text, o.status
FROM stripe_orders o
WHERE o.status IN ('processing', 'crediting')
   OR (o.status = 'initiated' AND o.created_at > (extract(epoch FROM now()) - 86400) * 1000)

UNION ALL
SELECT 'dispute:' || d.dispute_id, COALESCE(d.outcome, 'unresolved')
FROM stripe_payment_disputes d
WHERE d.outcome IS NULL
   OR d.outcome NOT IN ('won', 'lost', 'warning_closed', 'charge_refunded')
   OR d.reconciled_at IS NULL OR d.reconciled_at < d.updated_at
UNION ALL
SELECT 'refund:' || r.payment_intent_id, 'unreconciled'
FROM stripe_payment_refunds r
WHERE r.reconciled_at IS NULL OR r.reconciled_at < r.updated_at

UNION ALL
-- Legacy order totals do not identify chargebacks. Require a complete Stripe
-- observation after the last legacy change, retaining real dispute identities.
SELECT 'legacy-order:' || o.id::text, 'disputes-unverified'
FROM stripe_orders o
WHERE (
    o.stripe_legacy_activity_at IS NOT NULL
    OR o.reversed_at IS DISTINCT FROM o.facts_reversed_at
    OR o.restored_at IS DISTINCT FROM o.facts_restored_at
    OR (o.facts_reversed_at IS NULL AND o.facts_restored_at IS NULL AND
        (COALESCE(o.reversal_usd_cents, 0) > 0
         OR COALESCE(o.restored_usd_cents, 0) > 0
         OR COALESCE(o.dispute_reversed_usd_cents, 0) > 0))
    OR (COALESCE(o.dispute_reversed_usd_cents, 0) > 0 AND NOT EXISTS (
        SELECT 1 FROM stripe_payment_disputes d
        WHERE d.payment_intent_id = o.payment_intent_id AND NOT d.inquiry))
) AND (
    o.payment_intent_id IS NULL
    OR o.stripe_disputes_verified_at IS NULL
    OR o.stripe_disputes_verified_at < GREATEST(
        COALESCE(o.stripe_legacy_activity_at, 0),
        CASE WHEN o.reversed_at IS DISTINCT FROM o.facts_reversed_at
            THEN COALESCE(o.reversed_at, 0) ELSE 0 END,
        CASE WHEN o.restored_at IS DISTINCT FROM o.facts_restored_at
            THEN COALESCE(o.restored_at, 0) ELSE 0 END)
    OR EXISTS (
        SELECT 1 FROM stripe_payment_disputes d
        WHERE d.payment_intent_id = o.payment_intent_id
          AND (d.verified_at IS NULL OR d.verified_at < o.stripe_disputes_verified_at))
    OR (COALESCE(o.dispute_reversed_usd_cents, 0) > 0 AND NOT EXISTS (
        SELECT 1 FROM stripe_payment_disputes d
        WHERE d.payment_intent_id = o.payment_intent_id AND NOT d.inquiry))
)
