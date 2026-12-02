-- Recheck the first day for existing relationships touched by this fold.
WITH affected AS MATERIALIZED (
    SELECT ctid AS id,buyer,seller,contract_address,currency,item_id
    FROM shop.sale_first_purchase WHERE network=$1 AND first_day=ANY($2)
), positions AS (
    -- Seek the raw-seller index once per distinct lookup key, including all
    -- its item IDs. The shared priced CTE below proves the public seller.
    SELECT a.network,a.block_number,a.log_index
    FROM (SELECT DISTINCT buyer,seller,contract_address,currency FROM affected) k
    JOIN shop.sale_asset a USING(buyer,seller,contract_address,currency)
    WHERE a.network=$1 AND a.price>0 AND a.seller IS NOT NULL
    UNION
    -- A mediated bid can have a different raw seller. Start from the
    -- beneficiary index, resolving each candidate execution only once.
    SELECT p.network,p.block_number,p.log_index
    FROM (SELECT DISTINCT seller,currency FROM affected) k
    JOIN shop.sale_payment p ON p.beneficiary=k.seller AND p.currency=k.currency
    JOIN shop.sale_asset a USING(network,block_number,log_index)
    WHERE p.network=$1 AND p.consideration AND a.price>0 AND a.kind='bid' AND a.currency=p.currency
), execution AS MATERIALIZED (
    SELECT e.*,e.block_time/86400*86400 AS day FROM positions
    JOIN shop.sale_execution e USING(network,block_number,log_index)
)
