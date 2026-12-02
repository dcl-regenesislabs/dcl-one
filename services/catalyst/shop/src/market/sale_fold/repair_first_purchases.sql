, relationships AS (
    SELECT buyer,seller,contract_address,currency,item_id,id,NULL::bigint AS first_day FROM affected
    UNION ALL
    SELECT buyer,public_seller,contract_address,currency,item_id,NULL::tid,day
    FROM priced WHERE public_seller IS NOT NULL
)
MERGE INTO shop.sale_first_purchase f USING (
    -- Each affected relationship contributes its one target row; its purchases
    -- supply the earliest surviving day. GROUP BY also matches a null item ID.
    SELECT max(id) AS id,min(first_day) AS first_day FROM relationships
    GROUP BY buyer,seller,contract_address,currency,item_id HAVING max(id) IS NOT NULL
) remaining ON f.ctid=remaining.id
WHEN MATCHED AND remaining.first_day IS NULL THEN DELETE
WHEN MATCHED AND remaining.first_day<>f.first_day THEN UPDATE SET first_day=remaining.first_day
