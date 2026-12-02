, v1_contracts AS (
    SELECT contract_address FROM candidate_collections WHERE network='ethereum'
    UNION
    SELECT i.contract_address FROM shop.items i,requested_wallet w
    WHERE i.creator=w.address AND i.network='ethereum' AND i.chain_id=1 AND i.item_type='wearable_v1'
    UNION
    SELECT i.contract_address FROM shop.v1_royalty_item i,requested_wallet w WHERE i.creator=w.address
    UNION
    SELECT c.contract_address FROM shop.v1_royalty_collection c,requested_wallet w WHERE c.creator=w.address
), v1_resales AS MATERIALIZED (
    SELECT a.network,a.block_number,a.log_index,a.ordinal,i.creator
    FROM v1_contracts c JOIN shop.sale_asset a USING(contract_address)
    JOIN shop.sale_publication pub ON pub.network=a.network AND a.block_number<=pub.block_number
    JOIN shop.sale_execution execution
      ON (execution.network,execution.block_number,execution.log_index)=(a.network,a.block_number,a.log_index)
    CROSS JOIN requested_wallet w
    LEFT JOIN v1_resale_items i ON (i.network,i.block_number,i.log_index,i.ordinal)=
        (a.network,a.block_number,a.log_index,a.ordinal)
    WHERE a.network='ethereum' AND 'ethereum'=ANY($1) AND a.price>0 AND a.kind IN ('order','bid') AND a.item_id IS NULL AND a.token_id IS NOT NULL
      AND ($8::bigint IS NULL OR execution.block_time*1000 >= $8)
      AND ($9::bigint IS NULL OR execution.block_time*1000 <= $9)
      AND (i.creator=w.address OR i.creator IS NULL)
), summary_keys AS (
    SELECT * FROM wallet_keys
    UNION
    SELECT network,block_number,log_index,ordinal FROM v1_resales
    UNION
    SELECT a.network,a.block_number,a.log_index,a.ordinal
    FROM candidate_collections c JOIN shop.sale_asset a USING(network,contract_address)
    WHERE a.price>0 AND a.kind='order' AND a.item_id IS NOT NULL AND NOT EXISTS (
        SELECT FROM shop.items i WHERE (i.network,i.contract_address,i.item_id)=(a.network,a.contract_address,a.item_id)
          AND i.chain_id=CASE i.network WHEN 'ethereum' THEN 1 ELSE 137 END)
), scoped_assets AS NOT MATERIALIZED (
    SELECT a.* FROM summary_keys k JOIN shop.sale_asset a USING(network,block_number,log_index,ordinal)
)
