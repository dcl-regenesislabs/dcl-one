CREATE TEMP TABLE incoming_collection ON COMMIT DROP AS
SELECT s.id, btrim(s.name) AS name, lower(s.eth_address) AS eth_address, s.salt, s.contract_address, s.urn_suffix,
       s.third_party_id, s.created_at AT TIME ZONE 'UTC' AS created_at, s.updated_at AT TIME ZONE 'UTC' AS updated_at,
       -- A contract the node linked stays linked (collections_linked_contract_kept) while upstream has none.
       CASE WHEN pg_temp.builder_keep_node_rows() THEN COALESCE(lower(s.linked_contract_address), n.linked_contract_address)
            ELSE lower(s.linked_contract_address) END AS linked_contract_address,
       CASE WHEN pg_temp.builder_keep_node_rows() THEN COALESCE(s.linked_contract_network, n.linked_contract_network)
            ELSE s.linked_contract_network END AS linked_contract_network,
       s.lock,
       CASE WHEN s.web_link THEN s.forum_link END AS forum_link,
       CASE WHEN s.web_link AND s.forum_id > 0 THEN s.forum_id END AS forum_id,
       m.id IS NOT NULL AS imported
FROM (SELECT *, COALESCE(forum_link ~ '^https?://[^[:space:]]+$' AND char_length(forum_link) <= 2048
                         AND left(forum_link, char_length(:'forum_url') + 1) = :'forum_url' || '/', false) AS web_link
      FROM stage) s
LEFT JOIN dcl_migration.builder_imported m ON m.step = 'collection' AND m.id = s.id::text
LEFT JOIN builder.collections n ON n.id = s.id
WHERE btrim(s.name) <> '';

DO $nameless$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(id::text, ', ' ORDER BY id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT id, row_number() OVER (ORDER BY id) AS rn FROM stage WHERE btrim(name) = '') k;
  IF n > 0 THEN RAISE NOTICE
    'builder-server/collection: % collections with a blank name are not imported (one imported before stays as the node holds it), first: %; their new items load as loose drafts', n, ids;
  END IF; END $nameless$;

CREATE TEMP TABLE changed_collection ON COMMIT DROP AS
SELECT s.id FROM incoming_collection s JOIN builder.collections c ON c.id = s.id
WHERE (c.name, c.eth_address, c.salt, c.contract_address, c.urn_suffix, c.third_party_id, c.updated_at,
       c.linked_contract_address, c.linked_contract_network, c.lock, c.forum_link, c.forum_id)
      IS DISTINCT FROM
      (s.name, s.eth_address, s.salt, s.contract_address, s.urn_suffix, s.third_party_id, s.updated_at,
       s.linked_contract_address, s.linked_contract_network, s.lock, s.forum_link, s.forum_id);

DO $lock$ BEGIN
  PERFORM pg_temp.builder_lock_units(ARRAY(SELECT id FROM changed_collection), '{}');
  PERFORM pg_advisory_xact_lock(hashtextextended('builder.collections urn:' || u.urn_suffix, 0))
     FROM (SELECT DISTINCT s.urn_suffix FROM incoming_collection s
            WHERE s.third_party_id IS NOT NULL AND s.urn_suffix IS NOT NULL
              AND (NOT s.imported OR s.id IN (SELECT id FROM changed_collection))) u
    ORDER BY u.urn_suffix;
END $lock$;

-- With --keep-node-rows, a collection of the node's own (adopted, and not in this batch) that holds
-- the URN, contract or linked contract a written upstream collection needs gives way to it, unless
-- another holder of that key is not the node's own. A row sharing its URN with another of the batch
-- is left out (collection_urn_taken), so it displaces nothing.
CREATE TEMP TABLE collection_displaced ON COMMIT DROP AS
WITH written AS MATERIALIZED (
  SELECT s.* FROM incoming_collection s
   WHERE pg_temp.builder_keep_node_rows() AND (NOT s.imported OR s.id IN (SELECT id FROM changed_collection))
     AND NOT (s.third_party_id IS NOT NULL AND s.urn_suffix IS NOT NULL
              AND EXISTS (SELECT 1 FROM incoming_collection y
                           WHERE y.third_party_id IS NOT NULL AND y.urn_suffix = s.urn_suffix AND y.id <> s.id))),
holders AS MATERIALIZED (
  SELECT w.id AS upstream_id, x.id, 'URN ' || w.urn_suffix AS held
    FROM written w JOIN builder.collections x ON x.third_party_id IS NOT NULL AND x.urn_suffix = w.urn_suffix AND x.id <> w.id
   WHERE w.third_party_id IS NOT NULL AND w.urn_suffix IS NOT NULL
  UNION ALL
  SELECT w.id, x.id, 'contract ' || w.contract_address
    FROM written w JOIN builder.collections x ON x.contract_address = w.contract_address AND x.id <> w.id
  UNION ALL
  SELECT w.id, x.id, 'linked contract ' || w.linked_contract_network || ':' || w.linked_contract_address
    FROM written w JOIN builder.collections x
      ON (x.third_party_id, x.linked_contract_address, x.linked_contract_network)
       = (w.third_party_id, w.linked_contract_address, w.linked_contract_network) AND x.id <> w.id)
SELECT h.* FROM holders h
WHERE NOT EXISTS (SELECT 1 FROM holders o
                   WHERE o.upstream_id = h.upstream_id
                     AND (o.id IN (SELECT id FROM incoming_collection)
                          OR NOT pg_temp.builder_adopted('collection', o.id::text)));

DO $displace$ DECLARE r record; BEGIN
  PERFORM pg_temp.builder_lock_units(ARRAY(SELECT DISTINCT id FROM collection_displaced), '{}');
  SELECT d.id, d.upstream_id, d.held INTO r FROM collection_displaced d
   WHERE EXISTS (SELECT 1 FROM builder.collection_publications p WHERE p.collection_id = d.id)
      OR EXISTS (SELECT 1 FROM builder.validation_requests v WHERE v.collection_id = d.id)
   ORDER BY d.id LIMIT 1;
  IF FOUND THEN RAISE EXCEPTION
    'builder-server/collection: the node''s own collection % holds the % of upstream collection %, and it has a publication or a validation request, which the import does not delete; resolve it on the node, then run again',
    r.id, r.held, r.upstream_id;
  END IF;
  -- What a submission or publication leaves on the collection's rows (a third-party one writes neither
  -- table above): a curation of any status, as the node's own "submitted" test (ITEM_CURATED).
  SELECT d.id, d.upstream_id, d.held INTO r FROM collection_displaced d
   WHERE EXISTS (SELECT 1 FROM builder.items i
                  WHERE i.collection_id = d.id AND (i.is_published OR i.in_catalyst OR i.blockchain_item_id IS NOT NULL))
      OR EXISTS (SELECT 1 FROM builder.collection_curations k WHERE k.collection_id = d.id)
      OR EXISTS (SELECT 1 FROM builder.item_curations k JOIN builder.items i ON i.id = k.item_id
                  WHERE i.collection_id = d.id)
      OR EXISTS (SELECT 1 FROM builder.slot_usage_cheques q WHERE q.collection_id = d.id)
   ORDER BY d.id LIMIT 1;
  IF FOUND THEN RAISE EXCEPTION
    'builder-server/collection: the node''s own collection % holds the % of upstream collection %, and it was submitted or published (a curation, a slot cheque, or a published or deployed item), which the import does not delete; resolve it on the node, then run again',
    r.id, r.held, r.upstream_id;
  END IF;
  FOR r IN SELECT d.id, d.upstream_id, d.held FROM collection_displaced d ORDER BY d.id, d.upstream_id LOOP
    RAISE NOTICE 'builder-server/collection: displaced builder.collections % (the node''s own), which held the % of upstream collection %; deleted with its items, curations and events; if upstream also holds it, a run with --restart brings it back',
      r.id, r.held, r.upstream_id;
  END LOOP;
  PERFORM pg_temp.builder_displace(ARRAY(SELECT DISTINCT id FROM collection_displaced), '{}');
END $displace$;

CREATE TEMP TABLE collection_urn_taken ON COMMIT DROP AS
WITH asked AS MATERIALIZED (
  SELECT s.id, s.urn_suffix AS urn FROM incoming_collection s
   WHERE s.third_party_id IS NOT NULL AND s.urn_suffix IS NOT NULL
     AND (NOT s.imported OR s.id IN (SELECT id FROM changed_collection)))
SELECT a.id FROM asked a JOIN builder.collections x ON x.third_party_id IS NOT NULL AND x.urn_suffix = a.urn AND x.id <> a.id
UNION
SELECT a.id FROM asked a JOIN incoming_collection y ON y.third_party_id IS NOT NULL AND y.urn_suffix = a.urn AND y.id <> a.id;

DO $left_out$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(id::text, ', ' ORDER BY id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT id, row_number() OVER (ORDER BY id) AS rn FROM collection_urn_taken) k;
  IF n > 0 THEN RAISE NOTICE
    'builder-server/collection: % third-party collections whose URN another collection holds are left out, first: %; if upstream holds no such duplicate (a swap, or a row deleted and created again), start over (MAPPING.md, "Start over")', n, ids;
  END IF; END $left_out$;

CREATE TEMP TABLE refreshed_collection ON COMMIT DROP AS
SELECT id FROM changed_collection EXCEPT SELECT id FROM collection_urn_taken;

WITH moved AS (
  UPDATE builder.items AS i
     SET urn_suffix = s.urn_suffix || substr(i.urn_suffix, char_length(c.urn_suffix) + 1)
    FROM incoming_collection s JOIN builder.collections c ON c.id = s.id
   WHERE i.collection_id = s.id
     AND s.id IN (SELECT id FROM refreshed_collection)
     AND c.third_party_id IS NOT NULL AND s.urn_suffix IS NOT NULL AND c.urn_suffix <> s.urn_suffix
     AND left(i.urn_suffix, char_length(c.urn_suffix) + 1) = c.urn_suffix || ':'
  RETURNING i.id, pg_temp.builder_item_fingerprint(i) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'item', id::text, fingerprint FROM moved
ON CONFLICT (step, id) DO UPDATE SET fingerprint = EXCLUDED.fingerprint;

WITH refreshed AS (
  UPDATE builder.collections AS c
     SET (name, eth_address, salt, contract_address, urn_suffix, third_party_id, updated_at,
          linked_contract_address, linked_contract_network, lock, forum_link, forum_id, forum_claimed_at)
       = (s.name, s.eth_address, s.salt, s.contract_address, s.urn_suffix, s.third_party_id, s.updated_at,
          s.linked_contract_address, s.linked_contract_network, s.lock, s.forum_link, s.forum_id,
          -- a claim is a forum post the node has in flight; upstream's link replaces it
          CASE WHEN s.forum_link IS NULL THEN c.forum_claimed_at END)
    FROM incoming_collection s
   WHERE c.id = s.id AND s.id IN (SELECT id FROM refreshed_collection)
  RETURNING c.id, pg_temp.builder_collection_fingerprint(c) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'collection', id::text, fingerprint FROM refreshed
ON CONFLICT (step, id) DO UPDATE SET fingerprint = EXCLUDED.fingerprint, adopted = false;

WITH inserted AS (
  INSERT INTO builder.collections AS c
      (id, name, eth_address, salt, contract_address, urn_suffix, third_party_id,
       publication_pending, created_at, updated_at, linked_contract_address, linked_contract_network, lock,
       forum_link, forum_id)
  SELECT id, name, eth_address, salt, contract_address, urn_suffix, third_party_id,
         false, created_at, updated_at, linked_contract_address, linked_contract_network, lock,
         forum_link, forum_id
  FROM incoming_collection
  WHERE NOT imported AND id NOT IN (SELECT id FROM collection_urn_taken)
  RETURNING c.id, pg_temp.builder_collection_fingerprint(c) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'collection', id::text, fingerprint FROM inserted;
