-- Shared opening CTE. Each caller appends its creation-key selection.
WITH nft AS (
    SELECT COALESCE(max(last_block), -1) AS indexed FROM shop.chain_cursor
    WHERE indexer = $4 AND network = $1 AND chain_id = $3 AND quarantined_at IS NULL AND diverged_at IS NULL
),
