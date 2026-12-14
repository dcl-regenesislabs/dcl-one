-- `shop.nft` is vacuumed and analyzed after 10,000 changes rather than a
-- fraction of its millions of rows, so the visibility map its index-only
-- scans need stays current. Autovacuum storage parameters take a SHARE
-- UPDATE EXCLUSIVE lock and touch no row: reads and writes go on.
ALTER TABLE IF EXISTS shop.nft SET (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 10000,
    autovacuum_vacuum_insert_scale_factor = 0, autovacuum_vacuum_insert_threshold = 10000,
    autovacuum_analyze_scale_factor = 0, autovacuum_analyze_threshold = 10000);
