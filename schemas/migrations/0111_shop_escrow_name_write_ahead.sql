-- shop.escrow_actions and shop.name_transfers mark a claim made under the
-- record-before-send rule with `write_ahead`. Such a claim left `pending`
-- with no recorded `tx_hash` sent nothing, so a later claim with its key
-- takes it over after a grace period, and the reconciler marks a keyless
-- escrow action `error`. A row kept from before this step stays false: its
-- transaction may have been sent before its record, so it is never taken
-- over. A constant default changes the catalog only; no rewrite. The object
-- pass creates `escrow_actions_keyless_pending_idx` from the bootstrap.
ALTER TABLE IF EXISTS shop.escrow_actions ADD COLUMN IF NOT EXISTS write_ahead boolean NOT NULL DEFAULT false;
ALTER TABLE IF EXISTS shop.name_transfers ADD COLUMN IF NOT EXISTS write_ahead boolean NOT NULL DEFAULT false;
