\set ON_ERROR_STOP on
-- Run after every API replica uses the binary without checkpoint onboarding,
-- external checkpoint senders and reminder pollers have stopped, and the
-- database has a restorable backup. Set the acknowledgment only after those
-- conditions hold. The additive migration preserves all existing progress.
-- This explicit release deletes that progress and its indexes permanently;
-- rollback requires the matching backup. No other relation is dropped.
--   PGOPTIONS='-c catalyst.onboarding_writers_stopped=on' \
--     psql "$DATABASE_URL" -X -f schemas/releases/onboarding-checkpoints-retired.sql
BEGIN;
SET LOCAL lock_timeout = '10s';
DO $$
BEGIN
    IF to_regclass('meta.schema_steps') IS NULL THEN
        RAISE EXCEPTION 'not a migrated catalyst database (no meta.schema_steps)';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM meta.schema_steps WHERE step = '0131_onboarding_checkpoints_retired') THEN
        RAISE EXCEPTION 'run catalyst schema migrate with the binary without checkpoint onboarding first';
    END IF;
    IF current_setting('catalyst.onboarding_writers_stopped', true) IS DISTINCT FROM 'on' THEN
        RAISE EXCEPTION 'stop all old API replicas, checkpoint senders and reminder pollers, take a backup, then acknowledge with catalyst.onboarding_writers_stopped=on';
    END IF;
    IF to_regclass('explore_api.onboarding_checkpoints') IS NULL THEN
        RAISE NOTICE 'the onboarding checkpoints are already gone';
        RETURN;
    END IF;
    LOCK TABLE explore_api.onboarding_checkpoints IN ACCESS EXCLUSIVE MODE;
END $$;
DROP TABLE IF EXISTS explore_api.onboarding_checkpoints;
COMMIT;
