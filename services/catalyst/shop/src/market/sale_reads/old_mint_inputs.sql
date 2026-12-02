, mint_inputs AS MATERIALIZED (
    SELECT network,block_number,log_index,contract_address,buyer,block_time,venue_kind,seller,creator,
           NULL::boolean AS settled,NULL::numeric AS net
    FROM sales
)
