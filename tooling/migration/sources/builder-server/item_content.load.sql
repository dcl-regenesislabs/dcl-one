DO $lock$ BEGIN
  PERFORM 1 FROM builder.collections c
   WHERE c.id IN (SELECT i.collection_id FROM builder.items i WHERE i.id IN (SELECT item_id FROM stage))
   ORDER BY c.id FOR UPDATE;
  PERFORM 1 FROM builder.items i WHERE i.id IN (SELECT item_id FROM stage) ORDER BY i.id FOR UPDATE;
END $lock$;

CREATE TEMP TABLE refused_item ON COMMIT DROP AS
SELECT DISTINCT item_id FROM stage WHERE file = '' OR char_length(file) > 256 OR position('\' in file) > 0;

CREATE TEMP TABLE lost_item ON COMMIT DROP AS
SELECT DISTINCT s.item_id FROM stage s
JOIN dcl_migration.blob_missing b ON b.source = 'builder-server' AND b.object_key = s.hash;

DO $refused$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(item_id::text, ', ' ORDER BY item_id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT item_id, row_number() OVER (ORDER BY item_id) AS rn FROM refused_item) k;
  IF n > 0 THEN RAISE NOTICE
    'builder-server/item_content: % items whose contents name a file the node refuses are left out with their contents, first: %', n, ids;
  END IF; END $refused$;

DO $lost$ DECLARE n bigint; ids text; BEGIN
  SELECT count(*), string_agg(item_id::text, ', ' ORDER BY item_id) FILTER (WHERE rn <= 10) INTO n, ids
    FROM (SELECT item_id, row_number() OVER (ORDER BY item_id) AS rn FROM lost_item) k;
  IF n > 0 THEN RAISE NOTICE
    'builder-server/item_content: % items naming a file upstream lost are left out with their contents, first: %', n, ids;
  END IF; END $lost$;

CREATE TEMP TABLE current_stage ON COMMIT DROP AS
SELECT s.* FROM stage s
JOIN builder.items i ON i.id = s.item_id AND i.updated_at = s.item_updated_at AT TIME ZONE 'UTC'
WHERE s.item_id NOT IN (SELECT item_id FROM refused_item UNION SELECT item_id FROM lost_item);

DO $missing$ DECLARE n bigint; BEGIN
  SELECT count(DISTINCT h.hash) INTO n
    FROM (SELECT s.hash FROM current_stage s
          UNION SELECT i.video FROM builder.items i
           WHERE i.video IS NOT NULL AND i.id IN (SELECT item_id FROM current_stage)) h
   WHERE NOT EXISTS (SELECT 1 FROM dcl_migration.blob_inventory b
                      WHERE b.source = 'builder-server' AND b.object_key = h.hash);
  IF n > 0 THEN RAISE EXCEPTION
    'builder-server/item_content: % content hashes are not in dcl_migration.blob_inventory; copy the blobs first', n;
  ELSE NULL; END IF; END $missing$;

DO $oversized$ DECLARE n bigint; BEGIN
  SELECT count(DISTINCT b.object_key) INTO n
    FROM dcl_migration.blob_inventory b
   WHERE b.source = 'builder-server' AND b.size > 250000000
     AND b.object_key IN (SELECT s.hash FROM current_stage s
                          UNION SELECT i.video FROM builder.items i
                           WHERE i.video IS NOT NULL AND i.id IN (SELECT item_id FROM current_stage));
  IF n > 0 THEN RAISE EXCEPTION
    'builder-server/item_content: % content hashes are over 250,000,000 bytes, the largest file the node keeps', n;
  ELSE NULL; END IF; END $oversized$;

WITH written AS (
  INSERT INTO builder.uploaded_contents AS u (hash, size, uploaded_by, video)
  SELECT s.hash, b.size, lower(s.owner), bool_or(s.file = 'video.mp4')
  FROM current_stage s
  JOIN dcl_migration.blob_inventory b ON b.source = 'builder-server' AND b.object_key = s.hash
  GROUP BY s.hash, b.size, lower(s.owner)
  ON CONFLICT (hash, uploaded_by) DO UPDATE SET video = true
  WHERE EXCLUDED.video AND NOT u.video
  RETURNING u.uploaded_by || ':' || u.hash AS id, pg_temp.builder_uploaded_content_fingerprint(u) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'uploaded_content', id, fingerprint FROM written
ON CONFLICT (step, id) DO UPDATE SET fingerprint = EXCLUDED.fingerprint, adopted = false;

WITH written AS (
  INSERT INTO builder.uploaded_contents AS u (hash, size, uploaded_by, video)
  SELECT DISTINCT i.video, b.size, i.video_named_by, true
  FROM builder.items i
  JOIN dcl_migration.blob_inventory b ON b.source = 'builder-server' AND b.object_key = i.video
  WHERE i.video_named_by IS NOT NULL AND i.id IN (SELECT item_id FROM current_stage)
  ON CONFLICT (hash, uploaded_by) DO UPDATE SET video = true
  WHERE NOT u.video
  RETURNING u.uploaded_by || ':' || u.hash AS id, pg_temp.builder_uploaded_content_fingerprint(u) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'uploaded_content', id, fingerprint FROM written
ON CONFLICT (step, id) DO UPDATE SET fingerprint = EXCLUDED.fingerprint, adopted = false;

WITH written AS (
  INSERT INTO builder.item_contents AS c (item_id, file, hash, position, named_by)
  SELECT s.item_id, s.file, s.hash, s.position, lower(s.owner)
  FROM current_stage s
  ON CONFLICT (item_id, file) DO UPDATE SET hash = EXCLUDED.hash, position = EXCLUDED.position,
      named_by = CASE WHEN c.hash = EXCLUDED.hash THEN c.named_by ELSE EXCLUDED.named_by END
  WHERE (c.hash, c.position) IS DISTINCT FROM (EXCLUDED.hash, EXCLUDED.position)
  RETURNING c.item_id::text || ':' || c.file AS id, pg_temp.builder_item_content_fingerprint(c) AS fingerprint)
INSERT INTO dcl_migration.builder_imported (step, id, fingerprint)
SELECT 'item_content', id, fingerprint FROM written
ON CONFLICT (step, id) DO UPDATE SET fingerprint = EXCLUDED.fingerprint, adopted = false;
