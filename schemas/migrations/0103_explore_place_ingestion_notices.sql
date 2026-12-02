-- explore.moderation_hooks also carries the place ingestion notices of the
-- places-derive job (channel 'places_ingestion': a new place, an updated
-- place, places overwritten by a deployment, an ingestion error, a pass
-- summary), each with a `dedupe_key` so the periodic reconciliation queues a
-- notice once per state change; the partial unique index on
-- (channel, dedupe_key) comes with the object pass. Rows of the existing
-- channels keep a NULL key. The checks are replaced by name; the added column
-- is nullable, so the table is not rewritten. A database without the table
-- yet takes it whole from the object pass.
ALTER TABLE IF EXISTS explore.moderation_hooks ADD COLUMN IF NOT EXISTS dedupe_key text;
ALTER TABLE IF EXISTS explore.moderation_hooks DROP CONSTRAINT IF EXISTS moderation_hooks_channel_check;
ALTER TABLE IF EXISTS explore.moderation_hooks ADD CONSTRAINT moderation_hooks_channel_check CHECK (channel IN ('events','places','places_ingestion'));
ALTER TABLE IF EXISTS explore.moderation_hooks DROP CONSTRAINT IF EXISTS moderation_hooks_kind_check;
ALTER TABLE IF EXISTS explore.moderation_hooks ADD CONSTRAINT moderation_hooks_kind_check CHECK (
    CASE channel
        WHEN 'events' THEN kind IN ('submitted','edited','approved','rejected','deleted','profile_permissions','upcoming')
        WHEN 'places' THEN kind IN ('disabled','rating_upgraded')
        WHEN 'places_ingestion' THEN kind IN ('new','updated','overwritten','error','summary')
    END);
