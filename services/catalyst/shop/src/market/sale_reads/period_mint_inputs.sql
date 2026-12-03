, mint_inputs AS NOT MATERIALIZED (
    SELECT network,block_number,log_index,contract_address,buyer,block_time,venue_kind,seller,creator,settled,net
    FROM sold WHERE kind='mint' AND block_time >= $7
)
