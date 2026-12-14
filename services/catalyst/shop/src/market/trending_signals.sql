a.network, a.contract_address, coalesce(a.item_id, v1.item_id)::text AS item_id,
         a.price::text AS price, coalesce(i.creator, v1.creator) AS creator
     FROM shop.sale_execution e
     JOIN shop.sale_asset a USING (network, block_number, log_index)
     LEFT JOIN shop.items i ON (i.network, i.contract_address, i.item_id) = (a.network, a.contract_address, a.item_id)
       AND i.chain_id = $5
     LEFT JOIN LATERAL (
         SELECT issue.detail FROM shop.nft_event issue
         WHERE a.item_id IS NULL AND a.token_id IS NOT NULL
           AND (issue.network, issue.contract_address, issue.token_id) = (a.network, a.contract_address, a.token_id)
           AND issue.kind = 'issue_v1' AND (issue.block_number, issue.log_index) <= (a.block_number, a.log_index)
         ORDER BY issue.block_number DESC, issue.log_index DESC LIMIT 1
     ) issue ON true
     LEFT JOIN shop.collections co ON issue.detail IS NOT NULL
       AND (co.network, co.contract_address) = (a.network, a.contract_address) AND co.chain_id = $5
     LEFT JOIN shop.items v1 ON (v1.network, v1.contract_address) = (a.network, a.contract_address)
       AND v1.chain_id = $5 AND v1.urn = co.urn || ':' || issue.detail
     WHERE e.network = $1 AND e.block_number <= $2 AND e.block_time > $3
       AND e.kind IN ('store', 'order', 'bid', 'trade')
       AND (e.kind <> 'trade' OR NOT EXISTS (
           SELECT FROM shop.sale_asset other
           WHERE (other.network, other.block_number, other.log_index) = (a.network, a.block_number, a.log_index)
             AND other.ordinal <> a.ordinal))
       AND coalesce(a.item_id, v1.item_id) IS NOT NULL AND a.price > 0 AND a.currency = $4
     ORDER BY e.block_time DESC, e.block_number DESC, e.log_index DESC, a.ordinal DESC
     LIMIT $6
