-- A curation row resolved with a NULL curator before the strict committee
-- rule can hide a committee call the rule could not read. `strict` marks the
-- rows resolved under it; every existing row starts unmarked, so the gate
-- checks it again. `reason` names why a row's last read settled nothing. A
-- database without the table yet gets it, with both, from the object pass.
ALTER TABLE IF EXISTS shop.collection_event_tx ADD COLUMN IF NOT EXISTS strict boolean NOT NULL DEFAULT false;
ALTER TABLE IF EXISTS shop.collection_event_tx ADD COLUMN IF NOT EXISTS reason text CONSTRAINT collection_event_tx_reason
    CHECK (reason IN ('undecodable', 'malformed', 'other_tx', 'no_tx', 'rpc'));
ALTER TABLE IF EXISTS shop.collection_event_tx DROP CONSTRAINT IF EXISTS collection_event_tx_strict;
ALTER TABLE IF EXISTS shop.collection_event_tx ADD CONSTRAINT collection_event_tx_strict CHECK (NOT strict OR resolved);
