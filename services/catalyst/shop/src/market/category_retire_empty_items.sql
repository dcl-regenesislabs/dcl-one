WITH batch AS MATERIALIZED (
    SELECT ctid,network,contract_address,asset_id,item_bucket,empty_at_generation FROM shop.sale_category_scan
    WHERE network=$1 AND NOT complete AND scope='item'
    ORDER BY contract_address,asset_id LIMIT $2 FOR UPDATE SKIP LOCKED
)
DELETE FROM shop.sale_category_scan q USING batch b WHERE q.ctid=b.ctid AND (
    b.empty_at_generation=coalesce((SELECT generation FROM shop.sale_category_item_epoch WHERE (network,bucket)=(b.network,b.item_bucket)),0)
    OR NOT EXISTS (
    SELECT FROM shop.sale_asset a WHERE (a.network,a.contract_address,a.item_id)=(b.network,b.contract_address,b.asset_id)
      AND a.price>0
))
