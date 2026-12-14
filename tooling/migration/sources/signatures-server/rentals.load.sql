-- Upstream ids kept. Skipped: a signature the node holds under another id
-- (unless that row is one the upstream sync made, which a real listing
-- replaces), a second row of the batch with the signature, an asset the
-- previous step did not land, and a second open listing of an asset (the
-- node's one-open-per-asset rule; within a batch the latest wins).

-- Rows the upstream sync made carry an epoch `expiration`. A rent wins over an
-- `open` or `cancelled`: a row not rented takes the rent recorded for its
-- signature by a sync-made row (the node's or the batch's) or by the node's
-- row of its id, claimed first. Its `updated_at` stays upstream's, which the
-- periods step matches.
UPDATE stage s
   SET status = rent.status, started_at = rent.started_at, rented_days = rent.rented_days,
       period_chosen = COALESCE(rent.period_chosen, s.period_chosen), tenant = COALESCE(rent.tenant, s.tenant)
  FROM (SELECT DISTINCT ON (s.id) s.id, src.status, src.started_at, src.rented_days, src.period_chosen, src.tenant
          FROM stage s
          JOIN (SELECT n.id, n.signature, n.expiration < '1970-01-02' AS synced, n.status::text AS status,
                       n.started_at AT TIME ZONE 'UTC' AS started_at, n.rented_days, n.period_chosen, l.tenant,
                       n.updated_at AT TIME ZONE 'UTC' AS updated_at
                  FROM signatures.rentals n LEFT JOIN signatures.rental_listings l ON l.id = n.id
                UNION ALL
                SELECT t.id, t.signature, t.expiration AT TIME ZONE 'UTC' < '1970-01-02', t.status, t.started_at,
                       t.rented_days, t.period_chosen, t.tenant, t.updated_at
                  FROM stage t) src
            ON src.signature = s.signature AND src.status IN ('executed', 'claimed')
           AND (src.synced OR src.id = s.id)
         WHERE s.status NOT IN ('executed', 'claimed')
         ORDER BY s.id, src.status = 'claimed' DESC, src.updated_at DESC) rent
 WHERE s.id = rent.id;

-- The same rent reaches a listing the node already holds when its sync-made
-- row comes later (and is skipped below). Its `updated_at` is kept, so its
-- periods and later upstream versions still match it.
CREATE TEMP TABLE rental_node_rent AS
SELECT DISTINCT ON (r.id) r.id, h.status, h.started_at, h.rented_days, h.period_chosen, h.tenant
  FROM signatures.rentals r
  JOIN stage h ON h.signature = r.signature AND h.id <> r.id
 WHERE r.expiration >= '1970-01-02' AND r.status NOT IN ('executed', 'claimed')
   AND h.expiration AT TIME ZONE 'UTC' < '1970-01-02' AND h.status IN ('executed', 'claimed')
 ORDER BY r.id, h.status = 'claimed' DESC, h.updated_at DESC;

DO $node_rent$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(id::text, ', ' ORDER BY id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT id, row_number() OVER (ORDER BY id) AS rn FROM rental_node_rent) k;
  IF n > 0 THEN RAISE NOTICE
    'signatures-server/rentals: % listings on the node take the rent of a sync-made row of their signature, first: %', n, ids;
  END IF; END $node_rent$;

UPDATE signatures.rentals r
   SET status = n.status::signatures.rental_status, started_at = n.started_at AT TIME ZONE 'UTC',
       rented_days = n.rented_days, period_chosen = COALESCE(n.period_chosen, r.period_chosen), cancel_reason = NULL
  FROM rental_node_rent n
 WHERE r.id = n.id;

UPDATE signatures.rental_listings l
   SET tenant = COALESCE(n.tenant, l.tenant)
  FROM rental_node_rent n
 WHERE l.id = n.id;

DROP TABLE rental_node_rent;

-- Listings leaving `open` first, so the checks below see them closed when the
-- same batch carries their open replacement. Only open rows match, so the
-- rent-over-cancellation rule of the upsert has no case here. A node open row
-- is a listing its staged row keeps, so the ranking below always chooses it.
UPDATE signatures.rentals r
   SET status = s.status::signatures.rental_status, updated_at = s.updated_at AT TIME ZONE 'UTC'
  FROM stage s
 WHERE r.id = s.id AND r.signature = s.signature AND r.status = 'open' AND s.status <> 'open'
   AND r.updated_at <= s.updated_at AT TIME ZONE 'UTC';

-- Of the batch's rows sharing a signature one lands: one the filters below
-- take, then a real listing, then the row the node holds, then the earliest
-- (updated_at, id). The batch's open-per-asset check counts a newer open row
-- whether or not it lands itself.
CREATE TEMP TABLE rental_duplicate AS
SELECT id FROM (
    SELECT s.id, row_number() OVER (
             PARTITION BY s.signature
             ORDER BY NOT EXISTS (SELECT 1 FROM signatures.rental_assets a
                                  WHERE a.contract_address = s.contract_address AND a.token_id = s.token_id)
                      OR EXISTS (SELECT 1 FROM signatures.rentals x
                                 WHERE x.signature = s.signature AND x.id <> s.id
                                   AND NOT (x.expiration < '1970-01-02'
                                            AND s.expiration AT TIME ZONE 'UTC' >= '1970-01-02'
                                            AND NOT EXISTS (SELECT 1 FROM signatures.rentals y WHERE y.id = s.id)))
                      OR (s.status = 'open' AND EXISTS (
                            SELECT 1 FROM signatures.rentals r
                            WHERE r.contract_address = s.contract_address AND r.token_id = s.token_id
                              AND r.status = 'open' AND r.id <> s.id))
                      OR (s.status = 'open' AND EXISTS (
                            SELECT 1 FROM stage o
                            WHERE o.contract_address = s.contract_address AND o.token_id = s.token_id
                              AND o.status = 'open' AND o.signature <> s.signature
                              AND (o.updated_at, o.id) > (s.updated_at, s.id))),
                      s.expiration AT TIME ZONE 'UTC' < '1970-01-02',
                      EXISTS (SELECT 1 FROM signatures.rentals r
                              WHERE r.id = s.id AND r.signature = s.signature) DESC,
                      s.updated_at, s.id) AS rn
    FROM stage s) k
WHERE rn > 1;

DO $duplicates$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(id::text, ', ' ORDER BY id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT id, row_number() OVER (ORDER BY id) AS rn FROM rental_duplicate) k;
  IF n > 0 THEN RAISE NOTICE
    'signatures-server/rentals: % rentals share their signature with another of the batch and are skipped, first: %', n, ids;
  END IF; END $duplicates$;

-- A real listing new to the node replaces a sync-made row holding its
-- signature, when the insert below takes it; never the reverse.
DO $replaced$ DECLARE n bigint; ids text; BEGIN
  WITH gone AS (
    DELETE FROM signatures.rentals h
     USING stage s
     JOIN signatures.rental_assets a ON a.contract_address = s.contract_address AND a.token_id = s.token_id
     WHERE h.signature = s.signature AND h.id <> s.id
       AND h.expiration < '1970-01-02' AND s.expiration AT TIME ZONE 'UTC' >= '1970-01-02'
       AND s.id NOT IN (SELECT id FROM rental_duplicate)
       AND NOT EXISTS (SELECT 1 FROM signatures.rentals x WHERE x.id = s.id)
       -- the open-listing checks of the insert
       AND NOT (s.status = 'open' AND EXISTS (
             SELECT 1 FROM signatures.rentals r
             WHERE r.contract_address = s.contract_address AND r.token_id = s.token_id
               AND r.status = 'open' AND r.id <> s.id))
       AND NOT (s.status = 'open' AND EXISTS (
             SELECT 1 FROM stage o
             WHERE o.contract_address = s.contract_address AND o.token_id = s.token_id
               AND o.status = 'open' AND (o.updated_at, o.id) > (s.updated_at, s.id)
               AND o.id NOT IN (SELECT id FROM rental_duplicate)))
    RETURNING h.id)
  SELECT count(*), string_agg(id::text, ', ' ORDER BY id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT id, row_number() OVER (ORDER BY id) AS rn FROM gone) k;
  IF n > 0 THEN RAISE NOTICE
    'signatures-server/rentals: % sync-made rentals replaced by the listing of their signature, first: %', n, ids;
  END IF; END $replaced$;

WITH accepted AS (
INSERT INTO signatures.rentals
    (id, contract_address, token_id, network, chain_id, expiration, nonces, signature,
     rental_contract_address, status, target, rented_days, period_chosen, created_at, updated_at, started_at)
SELECT s.id, s.contract_address, s.token_id, s.network, s.chain_id, s.expiration AT TIME ZONE 'UTC',
       s.nonces, s.signature, s.rental_contract_address, s.status::signatures.rental_status, s.target,
       s.rented_days, s.period_chosen, s.created_at AT TIME ZONE 'UTC', s.updated_at AT TIME ZONE 'UTC',
       s.started_at AT TIME ZONE 'UTC'
FROM stage s
JOIN signatures.rental_assets a ON a.contract_address = s.contract_address AND a.token_id = s.token_id
WHERE s.id NOT IN (SELECT id FROM rental_duplicate)
  AND NOT EXISTS (SELECT 1 FROM signatures.rentals r WHERE r.signature = s.signature AND r.id <> s.id)
  AND NOT (s.status = 'open' AND EXISTS (
        SELECT 1 FROM signatures.rentals r
        WHERE r.contract_address = s.contract_address AND r.token_id = s.token_id
          AND r.status = 'open' AND r.id <> s.id))
  -- two open listings of one asset in this batch: only the latest lands
  AND NOT (s.status = 'open' AND EXISTS (
        SELECT 1 FROM stage o
        WHERE o.contract_address = s.contract_address AND o.token_id = s.token_id
          AND o.status = 'open' AND (o.updated_at, o.id) > (s.updated_at, s.id)
          AND o.id NOT IN (SELECT id FROM rental_duplicate)))
ON CONFLICT (id) DO UPDATE
   SET expiration = EXCLUDED.expiration, nonces = EXCLUDED.nonces,
       rental_contract_address = EXCLUDED.rental_contract_address, status = EXCLUDED.status,
       target = EXCLUDED.target, rented_days = EXCLUDED.rented_days,
       period_chosen = EXCLUDED.period_chosen, created_at = EXCLUDED.created_at,
       updated_at = EXCLUDED.updated_at, started_at = EXCLUDED.started_at,
       -- upstream keeps no reason: a node cancellation keeps its own while
       -- upstream also says cancelled, any other status clears it
       cancel_reason = CASE WHEN EXCLUDED.status = 'cancelled' THEN signatures.rentals.cancel_reason END
 WHERE signatures.rentals.signature = EXCLUDED.signature
   -- a newer node row is kept, except that a rent of the listing wins over a
   -- cancellation: an upstream `executed` or `claimed` replaces a `cancelled`
   -- row of any age, and the row takes the upstream `updated_at`, so later
   -- upstream versions and the listing's periods still match it
   AND (signatures.rentals.updated_at <= EXCLUDED.updated_at
        OR (signatures.rentals.status = 'cancelled' AND EXCLUDED.status IN ('executed', 'claimed')))
RETURNING id, signature
)

INSERT INTO signatures.rental_listings (id, lessor, tenant)
SELECT s.id, s.lessor, s.tenant
FROM stage s
JOIN accepted r ON r.id = s.id AND r.signature = s.signature
ON CONFLICT (id) DO UPDATE
   SET lessor = EXCLUDED.lessor, tenant = COALESCE(EXCLUDED.tenant, signatures.rental_listings.tenant);

DROP TABLE rental_duplicate;
