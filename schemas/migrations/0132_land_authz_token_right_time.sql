-- The time of each LAND and estate right's last event, stored beside its
-- position for the explorer map's reads. Metadata-only: the columns are
-- nullable and have no default, so no row is rewritten and the table's lock
-- lasts only as long as migrate does. The land-authz pass fills the rows
-- written before it, in batches after migrate (`indexer::fill_token_times`);
-- until then each row reads its time from the log, as before. The run locks
-- the table up front, in bounded attempts (DATABASE.md, "Schema migrations"),
-- and not at all once its columns are there.
ALTER TABLE IF EXISTS land_authz.token_right
    ADD COLUMN IF NOT EXISTS updated_time bigint,
    ADD COLUMN IF NOT EXISTS updated_time_block bigint;
