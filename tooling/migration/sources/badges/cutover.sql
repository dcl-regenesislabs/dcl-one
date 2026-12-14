-- Seeds the badge processor's five cursors at the import boundary, so the
-- processor's first pass starts where the upstream processor stopped instead
-- of at each source's head (MAPPING.md, "Processor cutover"). Run it on the
-- target with the processor off:
--
--   psql -X -v ON_ERROR_STOP=1 \
--     -v deployments_position=<id> -v client_events_position=<seq> \
--     -v last_covered_block=<Polygon block> [-v allow_ahead=1] \
--     "$TARGET_DATABASE_URL" -f tooling/migration/sources/badges/cutover.sql
--
-- `deployments_position` and `client_events_position` are what
-- cutover_positions.sql printed when the upstream processor stopped;
-- `last_covered_block` is the last Polygon block whose sales the legacy
-- processor counted. The sales cursors are seeded as fully processed through
-- that block, as the sales job records a published block.
--
-- It refuses, writing nothing, unless every sales input the job reads is
-- ready under the job's own rule: each log's index published over the
-- boundary (`catalogue::published_sql_on`), and the catalogue the sales are
-- described from served (the collections index's descriptive verdict when it
-- owns Polygon, `catalogue::index_verdict`, else a complete items mirror
-- pass). A cursor only moves forward: one at its seed keeps its position, so
-- a repeated run with the same values changes nothing, and one behind it
-- moves up and drops its gaps, which all lie below the seed. One strictly
-- ahead of its seed means a processor already ran past the boundary, and the
-- events between the two would never be evaluated: the script refuses,
-- unless `-v allow_ahead=1` is passed, which keeps such a cursor where it is
-- with a warning. Going back means deleting the cursor and seeding again
-- (MAPPING.md, "Processor cutover", rollback).
\set ON_ERROR_STOP on
\if :{?deployments_position}
\else
DO $missing$ BEGIN RAISE EXCEPTION 'badges/cutover: pass -v deployments_position=<id> (cutover_positions.sql, run when the upstream processor stopped)'; END $missing$;
\endif
\if :{?client_events_position}
\else
DO $missing$ BEGIN RAISE EXCEPTION 'badges/cutover: pass -v client_events_position=<seq> (cutover_positions.sql, run when the upstream processor stopped)'; END $missing$;
\endif
\if :{?last_covered_block}
\else
DO $missing$ BEGIN RAISE EXCEPTION 'badges/cutover: pass -v last_covered_block=<block>, the last Polygon block whose sales the upstream processor counted'; END $missing$;
\endif
\if :{?allow_ahead}
\else
\set allow_ahead 0
\endif
BEGIN;
SET LOCAL lock_timeout = '10s';
CREATE TEMP TABLE badge_cutover_boundary (
    deployments bigint NOT NULL CHECK (deployments >= 0),
    client_events bigint NOT NULL CHECK (client_events >= 0),
    block bigint NOT NULL CHECK (block >= 0),
    allow_ahead boolean NOT NULL
) ON COMMIT DROP;
INSERT INTO badge_cutover_boundary
VALUES (:'deployments_position', :'client_events_position', :'last_covered_block', :'allow_ahead');

CREATE TEMP TABLE badge_cutover_seed ON COMMIT DROP AS
SELECT 'deployments' AS source, deployments AS position, 0 AS log_index FROM badge_cutover_boundary
UNION ALL
SELECT 'client_events', client_events, 0 FROM badge_cutover_boundary
UNION ALL
SELECT log.source, b.block, 2147483647
FROM badge_cutover_boundary b
CROSS JOIN (VALUES ('sales:sale_event:matic'), ('sales:trade_event:matic'),
                   ('sales:nft_event:matic')) AS log(source);

-- A position past the head was not captured on this database.
DO $heads$
DECLARE
    b badge_cutover_boundary;
    head bigint;
BEGIN
    SELECT * INTO b FROM badge_cutover_boundary;
    SELECT coalesce(max(id), 0) INTO head FROM content.deployments;
    IF b.deployments > head THEN
        RAISE EXCEPTION 'badges/cutover: deployments_position % is past the last deployment (%): it was not captured on this database', b.deployments, head;
    END IF;
    SELECT coalesce(max(seq), 0) INTO head FROM social.client_events;
    IF b.client_events > head THEN
        RAISE EXCEPTION 'badges/cutover: client_events_position % is past the last client event (%): it was not captured on this database', b.client_events, head;
    END IF;
END
$heads$;

-- A cursor strictly ahead of its seed: a processor ran after the upstream
-- one stopped, and what it skipped between the seed and its cursor is lost.
DO $ahead$
DECLARE
    allowed boolean;
    ahead text;
BEGIN
    SELECT allow_ahead INTO allowed FROM badge_cutover_boundary;
    SELECT string_agg(format('%s at (%s, %s), seed (%s, %s)', cur.source, cur.position,
                             cur.log_index, s.position, s.log_index), '; ' ORDER BY cur.source)
    INTO ahead
    FROM social.badge_cursors cur JOIN badge_cutover_seed s USING (source)
    WHERE (cur.position, cur.log_index) > (s.position, s.log_index);
    IF ahead IS NULL THEN
        RETURN;
    ELSIF allowed THEN
        RAISE WARNING 'badges/cutover: keeping cursors ahead of their seed (allow_ahead): %', ahead;
    ELSE
        RAISE EXCEPTION 'badges/cutover: cursors already ahead of their seed: %', ahead
            USING HINT = 'A processor ran past the boundary, so the events between the seed and the cursor were never evaluated. Pass -v allow_ahead=1 to keep these cursors, or delete them and seed again (MAPPING.md, "Processor cutover").';
    END IF;
END
$ahead$;

-- The sales job reads each log up to its index's publish marker
-- (`catalogue::published_sql_on` on Polygon, chain 137): the whole history
-- walked, a fold published within 30 minutes (10 minutes of clock skew
-- ahead), out of quarantine. Each must have published the boundary.
DO $logs$
DECLARE
    unready text;
BEGIN
    SELECT string_agg(need.indexer, ', ' ORDER BY need.indexer) INTO unready
    FROM (VALUES ('sales'), ('trade_events'), ('nft')) AS need(indexer)
    WHERE NOT EXISTS (
        SELECT 1 FROM shop.chain_cursor c CROSS JOIN badge_cutover_boundary b
        WHERE c.indexer = need.indexer AND c.network = 'matic'
          AND c.full_history AND c.folded_block IS NOT NULL
          AND c.chain_id = 137 AND c.quarantined_at IS NULL
          AND c.folded_at <= timezone('UTC', now()) + interval '600 seconds'
          AND c.folded_at >= timezone('UTC', now()) - interval '1800 seconds'
          AND c.folded_block >= b.block);
    IF unready IS NOT NULL THEN
        RAISE EXCEPTION 'badges/cutover: the Polygon % index(es) have not published the boundary block within the last 30 minutes (shop.chain_cursor: full history, chain 137, not quarantined, folded_block >= last_covered_block)', unready;
    END IF;
END
$logs$;

-- The catalogue the sales are described from: once the collections index
-- owns Polygon (`shop.collection_projection.owned_at`), its descriptive
-- verdict; otherwise the items mirror, which must have completed a pass.
DO $catalogue$
DECLARE
    p shop.collection_projection;
    c shop.chain_cursor;
    refused text;
BEGIN
    SELECT * INTO p FROM shop.collection_projection WHERE network = 'matic';
    IF p.owned_at IS NULL THEN
        IF NOT EXISTS (SELECT 1 FROM shop.mirror_state
                       WHERE mirror = 'items' AND network = 'matic'
                         AND last_complete_pass_at IS NOT NULL) THEN
            RAISE EXCEPTION 'badges/cutover: the collections index does not own Polygon and the items mirror has no complete pass on matic';
        END IF;
        RETURN;
    END IF;
    SELECT * INTO c FROM shop.chain_cursor WHERE indexer = 'collections' AND network = 'matic';
    refused := CASE
        WHEN c.indexer IS NULL THEN 'has no cursor'
        WHEN c.chain_id IS DISTINCT FROM 137 THEN 'is not bound to chain 137'
        WHEN c.quarantined_at IS NOT NULL THEN 'is quarantined'
        WHEN c.diverged_at IS NOT NULL THEN 'found its block on another branch and is recovering'
        WHEN NOT c.full_history THEN 'has not walked its whole history'
        WHEN c.folded_block IS NULL OR c.folded_at IS NULL THEN 'has no published fold'
        WHEN p.projected_through IS DISTINCT FROM c.folded_block THEN 'has a catalogue that does not stand at its published fold'
        WHEN p.pending > 0 THEN 'has walked collections waiting for their creation read'
    END;
    IF refused IS NOT NULL THEN
        RAISE EXCEPTION 'badges/cutover: the collections index owns Polygon and %', refused;
    END IF;
END
$catalogue$;

WITH moved AS (
    INSERT INTO social.badge_cursors AS cur (source, position, log_index)
    SELECT source, position, log_index FROM badge_cutover_seed
    ON CONFLICT (source) DO UPDATE
        SET position = EXCLUDED.position, log_index = EXCLUDED.log_index,
            updated_at = timezone('UTC', now())
        WHERE (cur.position, cur.log_index) < (EXCLUDED.position, EXCLUDED.log_index)
    RETURNING cur.source
)
DELETE FROM social.badge_cursor_gaps g USING moved WHERE g.source = moved.source;

SELECT source, position, log_index FROM social.badge_cursors
WHERE source IN ('deployments', 'client_events', 'sales:sale_event:matic',
                 'sales:trade_event:matic', 'sales:nft_event:matic')
ORDER BY source;
COMMIT;
