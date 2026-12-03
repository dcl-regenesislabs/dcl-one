, catalogue_time_bound AS MATERIALIZED (
    -- The latest published execution gives a conservative on-chain time bound.
    SELECT latest.block_time FROM shop.sale_publication p
    CROSS JOIN LATERAL (
        SELECT e.block_time FROM shop.sale_execution e
        WHERE e.network=p.network AND e.block_number<=p.block_number
        ORDER BY e.block_number DESC,e.log_index DESC LIMIT 1
    ) latest
    WHERE p.network='matic'
), mint_creators AS (
    -- Store attribution is proved at Issue, before the Bought execution.
    -- A trade uses the creator at Traded, even within a creation block.
    SELECT s.network,s.contract_address,s.buyer,s.block_time,s.seller,s.settled,s.net,
           CASE WHEN s.venue_kind='store' THEN s.seller
                WHEN s.network='matic' THEN coalesce(earlier.account,later.previous_account,
                    CASE WHEN earlier.log_index IS NULL AND later.log_index IS NULL
                         THEN coalesce(seed.creator,c.creator) END)
                ELSE s.creator END AS creator
    FROM mint_inputs s JOIN shop.sale_publication pub USING(network)
    LEFT JOIN factory_creations f ON (f.network,f.contract_address)=(s.network,s.contract_address)
      AND (f.created_block,f.created_log)<(s.block_number,s.log_index)
    LEFT JOIN LATERAL (
        SELECT t.account,t.log_index FROM shop.collection_event t
        WHERE (t.network,t.contract_address)=(f.network,f.contract_address)
          AND t.kind='creatorship_transferred' AND (t.block_number,t.log_index)<(s.block_number,s.log_index)
        ORDER BY t.block_number DESC,t.log_index DESC LIMIT 1
    ) earlier ON s.network='matic' AND s.venue_kind='trade'
    LEFT JOIN LATERAL (
        SELECT t.previous_account,t.log_index FROM shop.collection_event t
        WHERE (t.network,t.contract_address)=(f.network,f.contract_address)
          AND t.kind='creatorship_transferred' AND (t.block_number,t.log_index)>(s.block_number,s.log_index)
          AND t.block_number<=pub.block_number
        ORDER BY t.block_number,t.log_index LIMIT 1
    ) later ON s.network='matic' AND s.venue_kind='trade' AND earlier.account IS NULL
    -- The walk deletes seeds past the retained block in the rewind transaction.
    LEFT JOIN shop.collection_seed seed ON (seed.network,seed.contract_address)=(f.network,f.contract_address)
      AND seed.verified AND seed.read_hash IS NOT NULL
      AND seed.read_block BETWEEN f.created_block AND pub.block_number
    -- The collections subgraph updates Collection.updatedAt on a creator transfer.
    LEFT JOIN shop.collections c ON (c.network,c.contract_address)=(f.network,f.contract_address)
      AND c.chain_id=137 AND c.created_at=f.created_at
      AND c.updated_at<=(SELECT block_time FROM catalogue_time_bound)
)