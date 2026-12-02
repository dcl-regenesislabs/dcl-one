-- Ethereum v1 sales have token IDs in the ledger. The latest Issue at
-- the sale position must resolve against rows from completed mirror copies,
-- or, once the collections index owns Ethereum, from its standing projection
-- (which publishes the v1 royalty catalogue with the rows it writes).
, v1_markers AS (
    SELECT mirror
    FROM shop.mirror_state
    WHERE network='ethereum' AND last_complete_pass_at IS NOT NULL
      AND (chain_id=1 OR (chain_id IS NULL AND pass_block_hash IS NULL))
    UNION
    SELECT copy FROM shop.collection_projection,
        unnest(ARRAY['collections','items']) AS copy
    WHERE network='ethereum' AND owned_at IS NOT NULL AND projected_through IS NOT NULL
), v1_resale_items AS NOT MATERIALIZED (
    SELECT a.network,a.block_number,a.log_index,a.ordinal,i.creator
    FROM shop.sale_asset a
    JOIN shop.v1_royalty_collection c ON c.contract_address=a.contract_address
    CROSS JOIN LATERAL (
        SELECT e.detail FROM shop.nft_event e
        WHERE (e.network,e.contract_address,e.token_id)=(a.network,a.contract_address,a.token_id)
          AND e.kind='issue_v1' AND (e.block_number,e.log_index)<=(a.block_number,a.log_index)
        ORDER BY e.block_number DESC,e.log_index DESC LIMIT 1
    ) issue
    JOIN shop.v1_royalty_item i ON i.contract_address=c.contract_address AND i.urn=c.urn || ':' || issue.detail
    WHERE a.network='ethereum' AND 'ethereum'=ANY($1) AND a.price>0
      AND a.kind IN ('order','bid') AND a.item_id IS NULL AND a.token_id IS NOT NULL
      AND EXISTS (SELECT FROM v1_markers WHERE mirror='collections')
      AND EXISTS (SELECT FROM v1_markers WHERE mirror='items')
)
