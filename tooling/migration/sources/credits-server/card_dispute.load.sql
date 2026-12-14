-- Only exact provider dispute identities are accepted from the guarded source.
-- These facts affect admission only; purchase and ledger loads carry money effects.
INSERT INTO credits.imported_card_disputes AS d
    (payment_intent, dispute_id, outcome, inquiry, updated_at)
SELECT payment_intent_id, dispute_id, outcome, inquiry, updated_at AT TIME ZONE 'UTC'
FROM stage
ON CONFLICT (payment_intent, dispute_id) DO UPDATE SET
    outcome = EXCLUDED.outcome, inquiry = EXCLUDED.inquiry, updated_at = EXCLUDED.updated_at
WHERE d.updated_at < EXCLUDED.updated_at AND d.outcome IS DISTINCT FROM 'won';

-- A matching win also protects financial settlement from delayed withdrawal events.
INSERT INTO credits.dispute_wins (payment_intent, dispute_id, event_id, created_at)
SELECT payment_intent_id, dispute_id, 'credits-server:dispute:' || dispute_id,
       updated_at AT TIME ZONE 'UTC'
FROM stage WHERE outcome = 'won'
ON CONFLICT (payment_intent, dispute_id) DO NOTHING;
