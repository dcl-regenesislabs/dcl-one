-- shop.escrow_actions and shop.name_transfers record each transaction's
-- signed bytes (`signed_tx`) with its hash before it is broadcast, as
-- shop.broker_purchases does, so the reconciler re-sends the same bytes
-- instead of leaving a dropped transaction `sent` forever. A recorded
-- transaction that looks dead (a finalized transaction holds its nonce, and
-- it has no receipt) is first noted in `dead_seen_at`; it is released only
-- when a second look at least ten minutes later agrees, and the released
-- hash is kept in `released_tx_hashes`. A transaction recorded
-- (`recorded_at`) more than seven days earlier is left for manual
-- reconciliation instead. No `write_ahead` flag is needed: no
-- claim of these ledgers is taken over while `pending`, and only a row with
-- `signed_tx` is ever released, so a row recorded before this step is
-- settled from its receipt alone. Nullable columns change the catalog only;
-- no rewrite.
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS signed_tx text;
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS dead_seen_at timestamp without time zone;
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS released_tx_hashes text[];
ALTER TABLE IF EXISTS shop.name_transfers ADD COLUMN IF NOT EXISTS signed_tx text;
ALTER TABLE IF EXISTS shop.name_transfers ADD COLUMN IF NOT EXISTS dead_seen_at timestamp without time zone;
ALTER TABLE IF EXISTS shop.name_transfers ADD COLUMN IF NOT EXISTS released_tx_hashes text[];
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS recorded_at timestamp without time zone;
ALTER TABLE IF EXISTS shop.name_transfers ADD COLUMN IF NOT EXISTS recorded_at timestamp without time zone;
