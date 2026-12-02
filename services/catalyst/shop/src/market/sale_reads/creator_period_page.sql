, recent AS MATERIALIZED (
    SELECT * FROM mint_creators
), totals AS MATERIALIZED (
    SELECT creator,count(*) AS mints,sum(net) AS earned,bool_or(seller IS NULL OR NOT settled) AS missing_payment
    FROM recent GROUP BY creator
), page AS MATERIALIZED (
    SELECT creator,mints,earned,CASE WHEN $8='sales' THEN mints ELSE earned END AS sort_key
    FROM totals WHERE creator IS NOT NULL ORDER BY sort_key DESC,creator LIMIT $9
), older AS MATERIALIZED (
    WITH scoped_assets AS MATERIALIZED (
        -- Store sellers prove their creator directly. Other venues and missing
        -- sellers still need attribution, even outside the returned page.
        SELECT a.* FROM shop.sale_asset a JOIN shop.sale_execution e USING(network,block_number,log_index)
        WHERE a.network=ANY($1) AND a.price>0 AND a.kind='mint' AND e.block_time < $7
          AND (e.kind<>'store' OR a.seller IS NULL OR a.seller IN (SELECT creator FROM page))
    )
