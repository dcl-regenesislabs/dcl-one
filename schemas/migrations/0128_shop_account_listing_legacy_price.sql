-- The Account listing rows' legacy order price and creation time (the
-- catalogue's legacy listings read them), and the rows' shape. The trigger
-- `account_listing_token_legacy_order`, which the object pass creates after
-- the steps, prices every row the refresh writes; the build job's reshape
-- pass prices the rows written before it, then records the shape, and the
-- catalogue reads live until then. A database without the tables gets them
-- whole from the object pass. Each statement waits at most 5 s for its
-- table's lock and takes none once its columns are there; the state table is
-- altered first, so the token table's lock is the last one the step takes.
ALTER TABLE IF EXISTS shop.account_listing_state ADD COLUMN IF NOT EXISTS rows_version integer;
ALTER TABLE IF EXISTS shop.account_listing_token
    ADD COLUMN IF NOT EXISTS legacy_price numeric(78,0),
    ADD COLUMN IF NOT EXISTS legacy_created_at bigint;
