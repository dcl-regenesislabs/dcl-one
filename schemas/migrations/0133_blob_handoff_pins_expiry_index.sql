-- The handoff pins keep no index on `expires_at`, which every renewal changes;
-- the expired-pin sweep scans the table. Dropping the index takes an ACCESS
-- EXCLUSIVE lock on the table for a moment.
DROP INDEX IF EXISTS ops.blob_handoff_pins_expires_at_idx;
