-- credits.revocations records each revokeCredits transaction before it is
-- broadcast: `signed_tx` holds its signed bytes and `sent_at` when it was
-- recorded, so a later pass re-sends the same bytes instead of signing a
-- second transaction. A recorded send that looks dead (a finalized
-- transaction holds its nonce, and it has no receipt) is first noted in
-- `dead_seen_at`; the row returns to `pending` only when a second look at
-- least ten minutes later agrees. A row sent before this step has no
-- `signed_tx` and is left to its receipt. Nullable columns change the
-- catalog only; no rewrite.
ALTER TABLE IF EXISTS credits.revocations ADD COLUMN IF NOT EXISTS signed_tx text;
ALTER TABLE IF EXISTS credits.revocations ADD COLUMN IF NOT EXISTS sent_at timestamp without time zone;
ALTER TABLE IF EXISTS credits.revocations ADD COLUMN IF NOT EXISTS dead_seen_at timestamp without time zone;
