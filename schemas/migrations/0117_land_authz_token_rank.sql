-- The LAND rank data on existing rights: each token's first Transfer by
-- position, and each active estate's member count. The object pass then
-- creates land_authz.token_rank and seeds it from these columns.
ALTER TABLE land_authz.token_right
    ADD COLUMN IF NOT EXISTS minted_block bigint,
    ADD COLUMN IF NOT EXISTS minted_log integer,
    ADD COLUMN IF NOT EXISTS estate_size integer;
UPDATE land_authz.token_right r
SET minted_block = f.block_number, minted_log = f.log_index
FROM (
    SELECT DISTINCT ON (e.token_address, e.token_id) e.token_address, e.token_id, e.block_number, e.log_index
    FROM land_authz.authz_event e
    WHERE e.token_id IS NOT NULL AND e.kind = 'transfer'
    ORDER BY e.token_address, e.token_id, e.block_number, e.log_index
) f
WHERE r.token_address = f.token_address AND r.token_id = f.token_id;
UPDATE land_authz.token_right r
SET estate_size = s.n
FROM (
    SELECT t.token_address, t.token_id, count(el.land_token_id)::integer AS n
    FROM land_authz.token_right t
    JOIN land_authz.index_cursor c ON c.estate_registry = t.token_address
    LEFT JOIN land_authz.estate_land el ON el.estate_token_id = t.token_id
    GROUP BY t.token_address, t.token_id
) s
WHERE r.token_address = s.token_address AND r.token_id = s.token_id;
