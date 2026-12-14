INSERT INTO shop.sale_category_dirty(network,block_number,log_index)
SELECT $1,b,l FROM unnest($2::bigint[],$3::integer[]) AS p(b,l)
ORDER BY b,l ON CONFLICT DO NOTHING
