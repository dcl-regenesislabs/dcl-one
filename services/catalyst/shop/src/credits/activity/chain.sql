-- $1 network, $2 lower bound exclusive, $3 upper bound inclusive.
-- Preserve the transaction's asset ordinals. A trade's single consideration
-- can pay for many NFTs, so aggregate each side independently.
SELECT e.block_number,e.log_index,e.tx_hash,e.block_time,e.kind,e.venue,
    jsonb_build_object('lines',l.lines,'payer',p.payer,'currency',p.currency,'gross',p.gross,
        'executionId',coalesce(o.detail,bid.bid_id),'consideration',p.legs,'settled',p.settled,'primary',l.mint,'payment',p.paid,'broker',b.broker,
        'caller',coalesce(n.caller,t.caller),'beneficiary',n.beneficiary,'name',n.name,'raw',t.assets,'signature',t.hashed_signature,'signer',t.signer,'marketplace',t.marketplace_address) facts
FROM shop.sale_execution e
LEFT JOIN shop.nft_event o ON e.kind='order' AND o.kind='order_successful'
    AND (o.network,o.block_number,o.log_index,o.tx_hash)=(e.network,e.block_number,e.log_index,e.tx_hash)
LEFT JOIN shop.sale_event bid ON e.kind='bid' AND bid.kind='bid_accepted'
    AND (bid.network,bid.block_number,bid.log_index,bid.tx_hash)=(e.network,e.block_number,e.log_index,e.tx_hash)
LEFT JOIN shop.name_purchase n ON e.kind='name_fee' AND (n.block_number,n.log_index,n.tx_hash)=(e.block_number,e.log_index,e.tx_hash)
LEFT JOIN shop.trade_event t ON e.kind='trade' AND (t.network,t.block_number,t.log_index,t.tx_hash)=(e.network,e.block_number,e.log_index,e.tx_hash)
LEFT JOIN LATERAL (
    SELECT EXISTS (SELECT FROM shop.broker_purchases b WHERE b.chain_id=$4::integer AND b.tx_hash=e.tx_hash)
        OR EXISTS (SELECT FROM shop.broker_purchases b WHERE b.chain_id=$4::integer
            AND b.released_tx_hashes IS NOT NULL AND b.released_tx_hashes @> ARRAY[e.tx_hash]::text[]) broker

) b ON true
CROSS JOIN LATERAL (
    SELECT bool_and(a.kind='mint') mint,
        jsonb_agg(jsonb_build_object('contract',a.contract_address,'token',a.token_id::text,'item',a.item_id::text,
            'name',i.name,'collection',c.name,'category',coalesce(k.category,shop.sale_item_category(i.item_type)),
            'ordinal',a.ordinal,'recipient',a.beneficiary,'deliveredTo',a.buyer) ORDER BY a.ordinal) lines
    FROM (SELECT a.ordinal,a.contract_address,a.item_id,a.token_id,a.beneficiary,a.buyer,a.kind,a.network,a.block_number,a.log_index
          FROM shop.sale_asset a
          WHERE (a.network,a.block_number,a.log_index)=(e.network,e.block_number,e.log_index) AND e.kind<>'store'
          UNION ALL
          SELECT l.ordinal,l.contract_address,l.item_id,a.token_id,l.beneficiary,coalesce(a.buyer,l.beneficiary),'mint',e.network,e.block_number,e.log_index
          FROM shop.verified_store_sale_line l LEFT JOIN shop.sale_asset a ON
          (a.network,a.block_number,a.log_index,a.ordinal)=(e.network,e.block_number,e.log_index,l.ordinal)
          WHERE e.kind='store' AND (l.block_number,l.bought_log,l.tx_hash)=(e.block_number,e.log_index,e.tx_hash)) a
    LEFT JOIN shop.sale_category k USING(network,block_number,log_index,ordinal)
    LEFT JOIN shop.items i ON (i.network,i.contract_address,i.item_id)=(a.network,a.contract_address,a.item_id) AND i.chain_id=$4
    LEFT JOIN shop.collections c ON (c.network,c.contract_address)=(i.network,i.contract_address) AND c.chain_id=$4
    WHERE (a.network,a.block_number,a.log_index)=(e.network,e.block_number,e.log_index)
) l
CROSS JOIN LATERAL (
    SELECT bool_and(p.settled) settled,
        jsonb_agg(jsonb_build_array(p.ordinal,p.currency,p.gross::text,p.payer,p.beneficiary) ORDER BY p.ordinal) legs,
        CASE WHEN count(DISTINCT p.payer)=1 AND bool_and(p.payer IS NOT NULL) THEN min(p.payer) END payer,
        CASE WHEN count(DISTINCT p.currency)=1 THEN min(p.currency) END currency,
        sum(p.gross)::text gross, bool_or(p.gross>0) paid
    FROM shop.sale_payment p
    WHERE (p.network,p.block_number,p.log_index)=(e.network,e.block_number,e.log_index) AND p.consideration
) p
WHERE e.network=$1 AND e.block_number>$2 AND e.block_number<=$3
ORDER BY e.block_number,e.log_index
