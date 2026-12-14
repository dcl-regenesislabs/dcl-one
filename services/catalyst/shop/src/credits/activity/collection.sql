SELECT e.block_number,e.log_index,''::text tx_hash,e.block_time,'collection'::text kind,e.contract_address::text venue,
    jsonb_build_object('name',c.name,'address',c.creator,'contract',c.contract_address,'count',c.items_count,
       'wearables',i.wearables,'emotes',i.emotes,'completeCounts',i.wearables+i.emotes=c.items_count) facts
FROM shop.collection_event e
JOIN shop.collections c USING(network,contract_address)
CROSS JOIN LATERAL (
    SELECT count(*) FILTER(WHERE shop.sale_item_category(item_type)='wearable') wearables,
           count(*) FILTER(WHERE shop.sale_item_category(item_type)='emote') emotes
    FROM shop.items i WHERE (i.network,i.contract_address,i.chain_id)=(c.network,c.contract_address,c.chain_id)
) i
WHERE e.network=$1 AND e.block_number>$2 AND e.block_number<=$3 AND e.kind='complete'
    AND c.chain_id=$4 AND c.is_completed AND NOT EXISTS (
       SELECT FROM shop.collection_event older WHERE older.network=e.network AND older.contract_address=e.contract_address
       AND older.kind='complete' AND (older.block_number,older.log_index)<(e.block_number,e.log_index))
ORDER BY e.block_number,e.log_index
