-- The node's id-source heads at the moment the upstream badge processor
-- stops: the `deployments_position` and `client_events_position` that
-- cutover.sql seeds (MAPPING.md, "Processor cutover"). SHARE waits for the
-- inserts already running and holds new ones until the read commits, so no
-- id at or below a printed head can still appear later (a sequence value is
-- drawn before its transaction commits).
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '10s';
LOCK TABLE content.deployments, social.client_events IN SHARE MODE;
SELECT (SELECT coalesce(max(id), 0) FROM content.deployments) AS deployments_position,
       (SELECT coalesce(max(seq), 0) FROM social.client_events) AS client_events_position;
COMMIT;
