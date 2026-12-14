), branches AS MATERIALIZED (
    SELECT DISTINCT p.network,p.block_number,c.category
    FROM shop.sale_publication p CROSS JOIN unnest($17::text[]) c(category)
    WHERE NOT $21::boolean AND p.network=ANY($1)
), live AS MATERIALIZED (
    SELECT k.* FROM fresh k JOIN branches b USING(network,category) WHERE k.block_number<=b.block_number
), page_keys AS (
    SELECT * FROM (
        SELECT hit.public_id,hit.block_time,hit.price FROM branches b CROSS JOIN LATERAL (
            SELECT k.public_id,k.block_time,k.price FROM saved k
            WHERE (k.network,k.category)=(b.network,b.category) AND k.block_number<=b.block_number
            ORDER BY CASE WHEN $18 THEN k.price END DESC,CASE WHEN NOT $18 THEN k.block_time END DESC,k.public_id
            LIMIT $19+$20
        ) hit
        UNION ALL SELECT public_id,block_time,price FROM live
    ) combined
    ORDER BY CASE WHEN $18 THEN price END DESC,CASE WHEN NOT $18 THEN block_time END DESC,public_id
    LIMIT $19 OFFSET $20
), capped AS (
    SELECT 1 FROM (
        SELECT 1 FROM live
        UNION ALL
        SELECT 1 FROM branches b CROSS JOIN LATERAL (
            SELECT 1 FROM saved k WHERE (k.network,k.category)=(b.network,b.category) AND k.block_number<=b.block_number
            LIMIT $22
        ) hit
    ) matched LIMIT $22
), page AS (
    SELECT a.public_id,a.item_id,a.contract_address,a.buyer,a.price,a.network,a.token_id,a.kind,
           e.block_time,e.tx_hash,seller.address AS seller FROM page_keys k
    JOIN shop.sale_asset a USING(public_id) JOIN shop.sale_execution e USING(network,block_number,log_index)
    CROSS JOIN LATERAL shop.sale_seller(e.kind,a.kind,a.seller,a.network,a.block_number,a.log_index,a.currency) seller
)
SELECT (SELECT count(*) FROM capped),
    EXISTS(SELECT FROM page WHERE seller IS NULL) OR ($9::text IS NOT NULL AND EXISTS(
        SELECT FROM seller_evidence ev JOIN shop.sale_asset a USING(network,block_number,log_index,ordinal)
        WHERE ev.address=$9 AND (EXISTS(SELECT FROM saved k JOIN branches b USING(network,category)
             WHERE k.public_id=a.public_id AND k.block_number<=b.block_number) OR EXISTS(SELECT FROM live k WHERE k.public_id=a.public_id)))),
