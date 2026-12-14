SELECT payment_intent_id, dispute_id, outcome, inquiry,
       to_timestamp(updated_at / 1000.0) AS updated_at
FROM stripe_payment_disputes
