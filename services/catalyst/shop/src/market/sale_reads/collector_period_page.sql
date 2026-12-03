-- Rank by purchases in the requested period before counting lifetime relationships.
, active AS (
    SELECT network,buyer,count(*) AS purchases,sum(price) AS spent
    FROM sales WHERE block_time >= $7 GROUP BY network,buyer
)
SELECT buyer,sum(purchases)::bigint AS purchases,sum(spent)::text AS spent,
       bool_or(network='ethereum') AS ethereum,bool_or(network='matic') AS matic
FROM active GROUP BY buyer
ORDER BY CASE WHEN $8 THEN sum(purchases) ELSE sum(spent) END DESC,buyer LIMIT $9
