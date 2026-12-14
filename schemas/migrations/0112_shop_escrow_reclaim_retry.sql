-- The reconciler sends again an escrow reclaim released as dead. It keeps in
-- `retry_released_count` how many released hashes the row held when a retry's
-- gas estimate reverted with the item no longer in escrow, so that retry is
-- not tried again; other failures stay retryable. NULL until the first such
-- revert. A nullable column changes the catalog only; no rewrite.
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS retry_released_count integer;
