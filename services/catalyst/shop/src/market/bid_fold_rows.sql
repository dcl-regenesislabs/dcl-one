INSERT INTO shop.nft_bid (network, contract_address, token_id, bidder, bid_id, seller, price, expires_at, status,
    created_block, created_log_index, created_at, updated_block, updated_log_index, updated_at, fingerprint)
SELECT $1, c.contract_address, c.token_id, c.bidder, c.bid_id,
    COALESCE(l.seller, (
        SELECT n.to_address FROM shop.nft_event n
        WHERE n.network = $1 AND n.contract_address = c.contract_address AND n.token_id = c.token_id
          AND n.kind = 'transfer' AND (n.block_number, n.log_index) < (c.block_number, c.log_index)
          AND c.block_number <= (SELECT indexed FROM nft)
          AND NOT EXISTS (
            SELECT 1 FROM shop.nft_contract k
            WHERE k.network = $1 AND k.contract_address = c.contract_address AND k.backfill_from_block IS NOT NULL
              AND COALESCE(k.backfilled_to_block, k.backfill_from_block - 1) < k.walked_from_block - 1)
        ORDER BY n.block_number DESC, n.log_index DESC LIMIT 1)),
    c.price, c.expires_at,
    CASE WHEN l.kind = 'bid_accepted' THEN 'accepted' WHEN l.kind = 'bid_cancelled' THEN 'cancelled'
         WHEN EXISTS (
            SELECT 1 FROM shop.sale_event a
            WHERE a.network = $1 AND a.contract_address = c.contract_address AND a.token_id = c.token_id
              AND a.kind = 'bid_accepted' AND (a.block_number, a.log_index) > (c.block_number, c.log_index)) THEN 'invalidated'
         ELSE 'open' END,
    c.block_number, c.log_index, c.block_time, l.block_number, l.log_index, l.block_time, c.fingerprint
FROM created c
CROSS JOIN LATERAL (
    SELECT e.kind, e.seller, e.block_number, e.log_index, e.block_time
    FROM shop.sale_event e
    WHERE e.network = $1 AND e.contract_address = c.contract_address
      AND e.token_id = c.token_id AND e.buyer = c.bidder AND e.kind <> 'mint'
      AND (e.block_number, e.log_index) >= (c.block_number, c.log_index)
    ORDER BY e.block_number DESC, e.log_index DESC
    LIMIT 1
) l
ON CONFLICT (network, contract_address, token_id, bidder) DO UPDATE SET
    bid_id = EXCLUDED.bid_id, seller = EXCLUDED.seller, price = EXCLUDED.price, expires_at = EXCLUDED.expires_at,
    status = EXCLUDED.status, created_block = EXCLUDED.created_block, created_log_index = EXCLUDED.created_log_index,
    created_at = EXCLUDED.created_at, updated_block = EXCLUDED.updated_block,
    updated_log_index = EXCLUDED.updated_log_index, updated_at = EXCLUDED.updated_at, fingerprint = EXCLUDED.fingerprint
WHERE (nft_bid.bid_id, nft_bid.seller, nft_bid.status, nft_bid.updated_block, nft_bid.updated_log_index, nft_bid.fingerprint)
    IS DISTINCT FROM (EXCLUDED.bid_id, EXCLUDED.seller, EXCLUDED.status, EXCLUDED.updated_block, EXCLUDED.updated_log_index, EXCLUDED.fingerprint)
