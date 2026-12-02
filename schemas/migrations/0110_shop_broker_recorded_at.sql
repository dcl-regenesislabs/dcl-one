-- shop.broker_purchases records when its current leg's transaction was
-- recorded (`recorded_at`), as shop.escrow_actions and shop.name_transfers
-- do. The seven-day limit on releasing a dead transaction reads it, so a key
-- re-armed long after its first claim still releases its newest transaction;
-- a leg recorded before this step falls back to the claim's `created_at`. A
-- nullable column changes the catalog only; no rewrite.
ALTER TABLE IF EXISTS shop.broker_purchases ADD COLUMN IF NOT EXISTS recorded_at timestamp without time zone;
