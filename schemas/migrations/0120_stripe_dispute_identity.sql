ALTER TABLE IF EXISTS credits.payment_reversals
    ADD COLUMN IF NOT EXISTS dispute_id text;
