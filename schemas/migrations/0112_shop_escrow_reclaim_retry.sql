-- The reconciler sends again an escrow reclaim released as dead. It keeps in
-- `retry_released_count` how many released hashes the row held when it last
-- re-armed it, so a retry that fails before its record (the row back in
-- `error` with that same count) is not retried again. NULL until the first
-- such re-arm. A nullable column changes the catalog only; no rewrite.
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS retry_released_count integer;
