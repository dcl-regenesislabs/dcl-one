-- The custom plan sees the actual number of active buyer/network pairs.
-- Small pages use buyer indexes. A broad page probes the returned wallet set
-- once per candidate sale instead of comparing every row with a long array.
, wanted AS MATERIALIZED (
    SELECT 'ethereum'::text AS network,unnest($7::text[]) AS buyer UNION ALL
    SELECT 'matic',unnest($8::text[])
), scoped_assets AS NOT MATERIALIZED (
    SELECT * FROM shop.sale_asset a
    WHERE CASE WHEN cardinality($7::text[])+cardinality($8::text[]) <= 256
          THEN (a.network='ethereum' AND a.buyer=ANY($7)) OR (a.network='matic' AND a.buyer=ANY($8))
          ELSE ((a.network,a.buyer) IN (SELECT network,buyer FROM wanted)) IS TRUE END
)
