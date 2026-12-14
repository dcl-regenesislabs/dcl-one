CREATE OR REPLACE FUNCTION pg_temp.builder_collection_fingerprint(c builder.collections) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(c.name, c.eth_address, c.salt, c.contract_address, c.urn_suffix, c.third_party_id,
                              c.publication_pending, c.created_at, c.updated_at, c.linked_contract_address,
                              c.linked_contract_network, c.lock, c.forum_link, c.forum_id, c.forum_claimed_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_item_fingerprint(i builder.items) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(i.collection_id, i.eth_address, i.name, i.description, i.thumbnail, i.video, i.type,
                              i.rarity, i.price, i.beneficiary, i.data, i.metrics, i.utility, i.mappings, i.urn_suffix,
                              i.blockchain_item_id, i.is_published, i.in_catalyst, i.total_supply,
                              i.local_content_hash, i.content_hash, i.catalyst_content_hash, i.created_at,
                              i.updated_at, i.video_named_by)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_item_content_fingerprint(f builder.item_contents) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(f.hash, f.position, f.named_by)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_uploaded_content_fingerprint(u builder.uploaded_contents) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(u.size, u.created_at, u.video)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_virtual_third_party_fingerprint(v builder.virtual_third_parties) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(v.managers, v.raw_metadata, v.is_programmatic, v.created_at, v.updated_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_collection_curation_fingerprint(k builder.collection_curations) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(k.collection_id, k.status, k.assignee, k.reviewed_by, k.rejection_reasons,
                              k.rejection_message, k.created_at, k.updated_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_item_curation_fingerprint(k builder.item_curations) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(k.item_id, k.status, k.content_hash, k.is_mapping_complete, k.created_at,
                              k.updated_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_collection_event_fingerprint(e builder.collection_events) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(e.collection_id, e.type, e.actor, e.actor_address, e.payload, e.created_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_slot_usage_cheque_fingerprint(q builder.slot_usage_cheques) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT md5(json_build_array(q.collection_id, q.third_party_id, q.signature, q.salt, q.qty, q.created_at,
                              q.updated_at)::text)
$$;

CREATE OR REPLACE FUNCTION pg_temp.builder_lock_units(unit_collections uuid[], unit_items uuid[]) RETURNS void
LANGUAGE plpgsql AS $$ BEGIN
  PERFORM 1 FROM builder.collections c WHERE c.id = ANY(unit_collections) ORDER BY c.id FOR UPDATE;
  PERFORM 1 FROM builder.items i WHERE i.collection_id = ANY(unit_collections) OR i.id = ANY(unit_items)
    ORDER BY i.id FOR UPDATE;
END $$;

-- `run --keep-node-rows`: the node's own rows are kept and recorded as adopted (node_untouched.sql).
CREATE OR REPLACE FUNCTION pg_temp.builder_keep_node_rows() RETURNS boolean LANGUAGE sql STABLE AS $$
  SELECT coalesce(current_setting('dcl_migration.keep_node_rows', true), '') = 'on'
$$;

-- PL/pgSQL, so this file also loads where the ledger predates `adopted` (start_over.sql).
CREATE OR REPLACE FUNCTION pg_temp.builder_adopted(row_step text, row_id text) RETURNS boolean
LANGUAGE plpgsql STABLE AS $$ BEGIN
  RETURN EXISTS (SELECT 1 FROM dcl_migration.builder_imported m WHERE m.step = row_step AND m.id = row_id AND m.adopted);
END $$;

CREATE OR REPLACE FUNCTION pg_temp.builder_adopted_count() RETURNS bigint LANGUAGE plpgsql STABLE AS $$
DECLARE n bigint := 0; BEGIN
  -- pg_catalog, not information_schema, which hides a table the role holds no privilege on.
  IF EXISTS (SELECT 1 FROM pg_catalog.pg_attribute att JOIN pg_catalog.pg_class rel ON rel.oid = att.attrelid
              JOIN pg_catalog.pg_namespace nsp ON nsp.oid = rel.relnamespace
              WHERE nsp.nspname = 'dcl_migration' AND rel.relname = 'builder_imported' AND att.attname = 'adopted'
              AND att.attnum > 0 AND NOT att.attisdropped) THEN
    EXECUTE 'SELECT count(*) FROM dcl_migration.builder_imported WHERE adopted' INTO n;
  END IF;
  RETURN n;
END $$;

-- Deletes the node's own collections and items that hold what an upstream row needs, with what
-- cascades from them, and forgets their ledger rows. Cheques of a deleted collection survive
-- (`ON DELETE SET NULL`); their recorded fingerprint follows.
CREATE OR REPLACE FUNCTION pg_temp.builder_displace(gone_collections uuid[], gone_items uuid[]) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE gone uuid[]; cheques uuid[]; BEGIN
  IF cardinality(gone_collections) = 0 AND cardinality(gone_items) = 0 THEN RETURN; END IF;
  gone := ARRAY(SELECT i.id FROM builder.items i WHERE i.collection_id = ANY(gone_collections) OR i.id = ANY(gone_items));
  cheques := ARRAY(SELECT q.id FROM builder.slot_usage_cheques q WHERE q.collection_id = ANY(gone_collections));
  DELETE FROM dcl_migration.builder_imported WHERE step = 'collection' AND id = ANY(gone_collections::text[]);
  DELETE FROM dcl_migration.builder_imported WHERE step = 'item' AND id = ANY(gone::text[]);
  DELETE FROM dcl_migration.builder_imported
   WHERE step = 'item_content'
     AND id = ANY(ARRAY(SELECT c.item_id::text || ':' || c.file FROM builder.item_contents c WHERE c.item_id = ANY(gone)));
  DELETE FROM dcl_migration.builder_imported
   WHERE step = 'item_curation'
     AND id = ANY(ARRAY(SELECT k.id::text FROM builder.item_curations k WHERE k.item_id = ANY(gone)));
  DELETE FROM dcl_migration.builder_imported
   WHERE step = 'collection_curation'
     AND id = ANY(ARRAY(SELECT k.id::text FROM builder.collection_curations k WHERE k.collection_id = ANY(gone_collections)));
  DELETE FROM dcl_migration.builder_imported
   WHERE step = 'collection_event'
     AND id = ANY(ARRAY(SELECT e.id::text FROM builder.collection_events e WHERE e.collection_id = ANY(gone_collections)));
  DELETE FROM builder.items WHERE id = ANY(gone);
  DELETE FROM builder.collections WHERE id = ANY(gone_collections);
  UPDATE dcl_migration.builder_imported m SET fingerprint = pg_temp.builder_slot_usage_cheque_fingerprint(q)
    FROM builder.slot_usage_cheques q
   WHERE q.id = ANY(cheques) AND m.step = 'slot_usage_cheque' AND m.id = q.id::text;
END $$;
