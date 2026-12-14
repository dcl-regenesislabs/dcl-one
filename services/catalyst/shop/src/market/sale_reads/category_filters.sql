 WHERE ($13::bigint IS NULL OR k.block_time>=$13) AND ($14::bigint IS NULL OR k.block_time<=$14)
   AND ($15::text IS NULL OR k.price>=$15::text::numeric) AND ($16::text IS NULL OR k.price<=$16::text::numeric)
   AND (($7::text IS NULL AND $8::text IS NULL AND $9::text IS NULL AND $10::text IS NULL
         AND $11::text IS NULL AND $12::text IS NULL AND NOT $23::boolean)
     OR EXISTS (SELECT FROM shop.sale_asset a JOIN shop.sale_execution e USING(network,block_number,log_index)
        CROSS JOIN LATERAL shop.sale_seller(e.kind,a.kind,a.seller,a.network,a.block_number,a.log_index,a.currency) seller
        WHERE a.public_id=k.public_id AND ($7 IS NULL OR a.kind=$7) AND ($8 IS NULL OR a.buyer=$8)
          AND ($10 IS NULL OR a.contract_address=$10) AND ($11 IS NULL OR a.item_id=$11::text::numeric)
          AND ($12 IS NULL OR a.token_id=$12::text::numeric) AND (NOT $23 OR seller.address IS NOT NULL)
          AND ($9 IS NULL OR seller.address=$9 OR (seller.address IS NULL AND EXISTS (SELECT FROM seller_evidence ev
              WHERE ev.address=$9 AND (ev.network,ev.block_number,ev.log_index,ev.ordinal)=(a.network,a.block_number,a.log_index,a.ordinal))))))
