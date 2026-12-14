WITH published AS MATERIALIZED (
    SELECT p.* FROM unnest($2::text[],$3::bigint[],$4::text[]) AS p(network,height,mana)
), scans AS (
    SELECT q.network,q.contract_address,q.scope,q.asset_id,q.after_block,q.after_log,p.height,p.mana,$5::text[] AS fixed_contracts
    FROM published p CROSS JOIN LATERAL (
        SELECT s.* FROM shop.sale_category_scan s WHERE s.network=p.network AND NOT s.complete
            AND s.empty_at_generation IS NULL AND s.after_block<=p.height
        UNION ALL
        SELECT stale.* FROM shop.sale_category_item_epoch e CROSS JOIN LATERAL (
            SELECT s.* FROM shop.sale_category_scan s
            WHERE (s.network,s.item_bucket)=(e.network,e.bucket) AND NOT s.complete
                AND s.empty_at_generation<e.generation AND s.after_block<=p.height
            OFFSET 0
        ) stale WHERE e.network=p.network
            AND EXISTS (SELECT FROM shop.sale_asset a
                WHERE (a.network,a.contract_address,a.item_id)=(stale.network,stale.contract_address,stale.asset_id)
                    AND a.price>0)
    ) q
    UNION ALL
    SELECT p.network,'','contract',-1,-1,-1,p.height,p.mana,$5::text[] FROM published p
    WHERE NOT EXISTS (SELECT FROM shop.sale_category_scan q WHERE q.network=p.network AND q.contract_address='')
)
SELECT DISTINCT network,block_number,log_index FROM (
    SELECT p.network,d.block_number,d.log_index FROM published p CROSS JOIN LATERAL (
        SELECT DISTINCT block_number,log_index FROM shop.sale_category_dirty
        WHERE network=p.network AND block_number<=p.height ORDER BY block_number,log_index LIMIT $1
    ) d
    UNION ALL
    SELECT s.network,pos.block_number,pos.log_index FROM scans s
