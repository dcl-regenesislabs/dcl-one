-- Drive period ranking from execution time even when the planner underestimates
-- the share of sales in the network's MANA currency.
, scoped_assets AS MATERIALIZED (
    SELECT a.* FROM shop.sale_execution e
    JOIN shop.sale_publication pub ON pub.network=e.network AND e.block_number<=pub.block_number
    CROSS JOIN LATERAL (
        SELECT a.* FROM shop.sale_asset a
        WHERE (a.network,a.block_number,a.log_index)=(e.network,e.block_number,e.log_index)
          AND a.price>0
        OFFSET 0
    ) a
    WHERE e.network=ANY($1) AND e.block_time >= $7
)
