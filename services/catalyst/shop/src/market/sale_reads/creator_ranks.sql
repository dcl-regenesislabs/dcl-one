, primary_sales AS MATERIALIZED (
    SELECT m.creator AS id,
           count(*) FILTER (WHERE m.block_time >= $7 AND ($7>0 OR eligible.address IS NOT NULL)) AS mints,
           coalesce(sum(m.net) FILTER (WHERE $7>0 OR eligible.address IS NOT NULL),0) AS net,
           count(DISTINCT m.buyer) AS collectors,
           count(DISTINCT (m.network,m.contract_address)) AS collections,
           bool_or(m.block_time >= $7 AND (m.seller IS NULL OR NOT m.settled)) AS missing_payment
    FROM mint_creators m
    LEFT JOIN collections eligible ON $7=0 AND (eligible.network,eligible.address)=(m.network,m.creator)
    GROUP BY m.creator
), lifetime_sellers AS (
    SELECT s.seller AS id,count(*) AS sales,count(DISTINCT s.buyer) AS collectors
    FROM sales s JOIN collections c ON (c.network,c.address)=(s.network,s.seller)
    WHERE $7=0 GROUP BY s.seller
), lifetime_earnings AS (
    SELECT address,sum(earned) AS earned,bool_or(unknown_proceeds>0) AS unresolved
    FROM account_values JOIN collections USING(network,address)
    WHERE $7=0 GROUP BY address
), totals AS (
    SELECT id,mints AS sales,net AS earned,collectors,collections,mints,net AS primary_net
    FROM primary_sales WHERE $7>0 AND id IS NOT NULL AND mints>0
    UNION ALL
    SELECT c.address,coalesce(s.sales,0),coalesce(a.earned,0),coalesce(s.collectors,0),
           c.collections,coalesce(m.mints,0),coalesce(m.net,0)
    FROM collections c
    LEFT JOIN lifetime_sellers s ON s.id=c.address
    LEFT JOIN lifetime_earnings a USING(address)
    LEFT JOIN primary_sales m ON m.id=c.address
    WHERE $7=0 AND (s.sales>0 OR ($8 IN ('sales','volume') AND m.mints>0))
), page AS (
    SELECT *,CASE WHEN $8='sales' THEN mints
                  WHEN $8='volume' AND $7=0 THEN primary_net ELSE earned END AS sort_key
    FROM totals ORDER BY sort_key DESC,id LIMIT $9
)
SELECT coalesce((SELECT jsonb_agg(jsonb_build_object('id',id,'sales',sales,'earned',earned::text,
       'uniqueCollectors',collectors,'collections',collections) ORDER BY sort_key DESC,id) FROM page),'[]'::jsonb),
       EXISTS(SELECT FROM primary_sales WHERE missing_payment)
         OR ($7=0 AND EXISTS(SELECT FROM lifetime_earnings WHERE unresolved)),
       ($7=0 AND EXISTS(SELECT FROM founders WHERE creator IS NULL))
         OR (($7>0 OR $8 IN ('sales','volume')) AND EXISTS(SELECT FROM primary_sales WHERE id IS NULL))
