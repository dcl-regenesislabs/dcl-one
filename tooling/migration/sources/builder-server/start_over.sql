\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '10s';
DO $prerequisite$ BEGIN
  IF to_regclass('builder.linked_collection_publications') IS NOT NULL THEN
    RAISE EXCEPTION 'builder-server: builder.linked_collection_publications still references builder.collections; run schemas/releases/builder-linked-publications-retired.sql before starting over';
  END IF; END $prerequisite$;
LOCK TABLE builder.collections, builder.items, builder.uploaded_contents, builder.item_contents,
           builder.virtual_third_parties, builder.collection_curations, builder.item_curations,
           builder.collection_events, builder.slot_usage_cheques, builder.collection_publications,
           builder.validation_requests, builder.validation_pictures, builder.collection_slack_threads
           IN ACCESS EXCLUSIVE MODE;
\ir fingerprint.sql
DO $kept$ BEGIN
  IF pg_temp.builder_adopted_count() > 0 THEN RAISE EXCEPTION
    'builder-server: the node holds % builder rows of its own that a run with --keep-node-rows kept (dcl_migration.builder_imported.adopted), and starting over would delete them; a node that keeps its own rows cannot start over: run `migrate.py run builder-server --keep-node-rows --restart` for a full pass instead',
    pg_temp.builder_adopted_count();
  END IF; END $kept$;
\if :{?unrecorded_import}
DO $unrecorded$ BEGIN
  IF EXISTS (SELECT 1 FROM dcl_migration.builder_imported) THEN
    RAISE EXCEPTION 'builder-server: unrecorded_import is for a node whose import kept no ledger, and dcl_migration.builder_imported holds rows; start over without it';
  END IF; END $unrecorded$;
\else
\ir node_untouched.sql
\endif
DO $start_over$ BEGIN
  IF EXISTS (SELECT 1 FROM builder.collection_publications) OR EXISTS (SELECT 1 FROM builder.validation_requests) THEN
    RAISE EXCEPTION 'builder-server: the node holds collection publications or validation requests, so it has taken builder writes and cannot start over';
  END IF; END $start_over$;
TRUNCATE builder.collections, builder.items, builder.item_contents, builder.uploaded_contents,
         builder.virtual_third_parties, builder.collection_curations, builder.item_curations,
         builder.collection_events, builder.slot_usage_cheques, builder.collection_publications,
         builder.validation_requests, builder.validation_pictures, builder.collection_slack_threads;
DELETE FROM dcl_migration.builder_imported;
DELETE FROM dcl_migration.checkpoint WHERE source = 'builder-server';
COMMIT;
