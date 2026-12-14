-- The cap applies before absent creators are discarded. Tomorrow's strictly
-- newer window is a prefix of today's capped order, including future-dated sales.
), windows(start_at) AS (VALUES ($3::bigint), ($3::bigint + 86400)),
earnings AS (
    SELECT w.start_at, lower(s.creator) COLLATE "C" AS creator, count(*) AS sales,
           sum(CASE WHEN s.price ~ '^[0-9]+$'
                         AND s.price::numeric <= 340282366920938463463374607431768211455
                    THEN s.price::numeric ELSE 0 END) AS volume
    FROM signals s JOIN windows w ON s.block_time > w.start_at
    WHERE s.creator IS NOT NULL GROUP BY 1,2
), roster AS MATERIALIZED (
    SELECT creator COLLATE "C" AS creator, count(*) AS items, count(DISTINCT contract_address) AS collections
    FROM shop.items WHERE $7 AND network=$1 AND search_is_collection_approved AND creator IS NOT NULL GROUP BY 1
    UNION ALL
    SELECT creator,items,collections FROM shop.creator_rail_part
    WHERE NOT $7 AND network=$1 AND window_start=$8 AND items>0
), contribution AS MATERIALIZED (
    SELECT coalesce(e.start_at,r.start_at) AS window_start,coalesce(e.creator,r.creator) AS creator,
           coalesce(e.volume,0) AS volume,coalesce(e.sales,0) AS sales,
           coalesce(r.items,0) AS items,coalesce(r.collections,0) AS collections
    FROM earnings e FULL JOIN (SELECT * FROM windows CROSS JOIN roster) r USING(start_at,creator)
), changed AS (
    SELECT * FROM contribution
    UNION ALL
    SELECT p.window_start,p.creator,0,0,0,0 FROM shop.creator_rail_part p
    WHERE p.network=$1 AND (p.sales>0 OR p.items>0) AND NOT EXISTS (
        SELECT FROM contribution c WHERE (c.window_start,c.creator)=(p.window_start,p.creator)
    )
), updated AS (
INSERT INTO shop.creator_rail_part AS p(network,window_start,creator,volume,sales,items,collections)
SELECT $1,window_start,creator,volume,sales,items,collections FROM changed ORDER BY window_start,creator
ON CONFLICT(network,window_start,creator) DO UPDATE SET
    volume=excluded.volume, sales=excluded.sales, items=excluded.items, collections=excluded.collections
WHERE (p.volume,p.sales,p.items,p.collections) IS DISTINCT FROM
      (excluded.volume,excluded.sales,excluded.items,excluded.collections)
)
SELECT count(*) FROM signals
