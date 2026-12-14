   coalesce((SELECT jsonb_agg(jsonb_build_object('id',public_id,'itemId',item_id::text,
       'contractAddress',contract_address,'buyer',buyer,'seller',seller,'price',price::text,
       'network',upper(network),'chainId',CASE WHEN network='ethereum' THEN 1 ELSE 137 END,
       'timestamp',block_time*1000,'tokenId',token_id::text,'txHash',tx_hash,'type',kind)
       ORDER BY CASE WHEN $18 THEN price END DESC,CASE WHEN NOT $18 THEN block_time END DESC,public_id) FROM page),'[]'::jsonb)
