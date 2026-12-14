\set ON_ERROR_STOP on
-- Retires the item history replay's tables. Run it once, with the
-- administrative role, after every replica runs a binary without the replay
-- and `catalyst schema migrate` recorded step
-- 0109_content_item_history_replay_retired; it refuses to run earlier.
--   content.item_history_replay: the pass in progress and the operator's stop
--     switch.
--   content.item_history_replay_peers: that pass's per-peer checkpoints.
--   content.item_history_coverage: the last completed pass. Nothing reads it:
--     a third-party item URN is decided by the builder's own items.
-- The drop is not reversible: rollback needs the matching backup.
--   psql "$DATABASE_URL" -X -f schemas/releases/content-item-history-replay-retired.sql
BEGIN;
SET LOCAL lock_timeout = '10s';
DO $$
DECLARE
    present int;
BEGIN
    IF to_regclass('meta.schema_steps') IS NULL THEN
        RAISE EXCEPTION 'not a migrated catalyst database (no meta.schema_steps)';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM meta.schema_steps WHERE step = '0109_content_item_history_replay_retired') THEN
        RAISE EXCEPTION 'run catalyst schema migrate with the binary without the item history replay first';
    END IF;
    SELECT count(*) INTO present
    FROM unnest(ARRAY['content.item_history_replay', 'content.item_history_replay_peers',
                      'content.item_history_coverage']) AS t(name)
    WHERE to_regclass(t.name) IS NOT NULL;
    IF present = 0 THEN
        RAISE NOTICE 'the item history replay tables are already gone';
        RETURN;
    END IF;
    IF present <> 3 THEN
        RAISE EXCEPTION 'only % of the 3 item history replay tables remain: restore the backup or drop them by hand', present;
    END IF;
    IF EXISTS (SELECT 1 FROM content.item_history_replay_peers
               WHERE updated_at > timezone('UTC', now()) - interval '10 minutes') THEN
        RAISE EXCEPTION 'a replay checkpoint moved in the last ten minutes: a sync leader of the old build is still running';
    END IF;
END $$;
DROP TABLE IF EXISTS content.item_history_replay_peers;
DROP TABLE IF EXISTS content.item_history_replay;
DROP TABLE IF EXISTS content.item_history_coverage;
COMMIT;
