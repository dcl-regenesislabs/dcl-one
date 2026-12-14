-- Each scope supplies at most the distinct positions the caller can consume.
-- A numeric item and a v1 Issue/royalty proof classify disjoint sets of assets.
WITH metadata_assets AS NOT MATERIALIZED (
    SELECT a.* FROM shop.sale_asset a
    WHERE s.scope='item' AND (a.network,a.contract_address,a.item_id)=(s.network,s.contract_address,s.asset_id)
      AND a.price>0
    UNION ALL
    SELECT a.* FROM shop.sale_asset a
    WHERE s.scope<>'item' AND s.contract_address<>'' AND s.network='ethereum'
      AND (a.network,a.contract_address)=(s.network,s.contract_address)
      AND a.kind IN ('order','bid') AND a.item_id IS NULL AND a.token_id IS NOT NULL AND a.price>0
      AND (s.scope<>'token' OR a.token_id=s.asset_id)
)
SELECT DISTINCT block_number,log_index FROM (
    (SELECT block_number,log_index FROM shop.sale_execution WHERE s.contract_address='' AND network=s.network
      AND block_number<=s.height AND (block_number,log_index)>(s.after_block,s.after_log) ORDER BY block_number,log_index LIMIT $1)
    UNION ALL
    (SELECT DISTINCT block_number,log_index FROM shop.sale_category WHERE s.contract_address='' AND network=s.network
      AND block_number<=s.height AND (block_number,log_index)>(s.after_block,s.after_log) ORDER BY block_number,log_index LIMIT $1)
    UNION ALL
    (SELECT DISTINCT a.block_number,a.log_index FROM metadata_assets a
      LEFT JOIN shop.items i ON s.scope='item' AND (i.network,i.contract_address,i.item_id)=(a.network,a.contract_address,a.item_id)
        AND i.chain_id=CASE a.network WHEN 'ethereum' THEN 1 ELSE 137 END
      LEFT JOIN shop.sale_category k ON (k.network,k.block_number,k.log_index,k.ordinal)=(a.network,a.block_number,a.log_index,a.ordinal)
      WHERE a.block_number<=s.height AND (a.block_number,a.log_index)>(s.after_block,s.after_log)
        AND (s.network<>'ethereum' OR s.contract_address<>ALL(s.fixed_contracts))
        AND (k.public_id IS NOT NULL OR (a.currency=s.mana AND EXISTS (
            SELECT FROM shop.sale_execution e WHERE (e.network,e.block_number,e.log_index)=(a.network,a.block_number,a.log_index)
              AND (e.kind<>'trade' OR NOT EXISTS (
                  SELECT FROM shop.sale_asset sibling WHERE (sibling.network,sibling.block_number,sibling.log_index)=
                      (a.network,a.block_number,a.log_index) AND sibling.ordinal<>a.ordinal))
        )))
        AND k.category IS DISTINCT FROM CASE WHEN s.scope='item' THEN shop.sale_item_category(i.item_type)
            WHEN EXISTS (SELECT FROM shop.sale_v1_item_at(a.contract_address,a.token_id,a.block_number,a.log_index)) THEN 'wearable' END
      ORDER BY a.block_number,a.log_index LIMIT $1)
) candidates ORDER BY block_number,log_index LIMIT $1
