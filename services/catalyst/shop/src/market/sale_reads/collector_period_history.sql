, relationships AS (
    SELECT network,buyer,count(DISTINCT seller) AS supported,
           count(DISTINCT (contract_address,item_id)) FILTER (WHERE rarity IN ('unique','mythic')) AS rare_items
    FROM sales GROUP BY network,buyer
)
SELECT buyer,max(supported)::bigint,max(rare_items)::bigint FROM relationships GROUP BY buyer
