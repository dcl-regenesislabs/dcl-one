DELETE FROM shop.items i
WHERE i.network=$1
  AND NOT EXISTS (
      SELECT FROM unnest($2::text[],$3::text[],$4::text[]) AS keep(contract,item,urn)
      WHERE (keep.contract,keep.item::numeric,keep.urn)=(i.contract_address,i.item_id,i.urn)
  )
