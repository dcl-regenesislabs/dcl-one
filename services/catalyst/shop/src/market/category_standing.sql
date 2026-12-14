SELECT NOT EXISTS (
    SELECT FROM unnest($1::text[],$2::bigint[]) AS p(net,height)
    LEFT JOIN shop.sale_category_scan cursor ON cursor.network=p.net AND cursor.contract_address=''
    WHERE cursor.complete IS DISTINCT FROM true
       OR EXISTS (SELECT FROM shop.sale_category_scan s
                  WHERE s.network=p.net AND NOT s.complete AND s.after_block<=p.height)
       OR EXISTS (SELECT FROM shop.sale_category_dirty d
                  WHERE d.network=p.net AND d.block_number<=p.height)
)
