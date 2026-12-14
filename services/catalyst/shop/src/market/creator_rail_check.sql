WITH sources AS (
    SELECT n.network,coalesce(
        (SELECT jsonb_object_agg(c.slot,c.changed::text) FROM shop.creator_rail_change c WHERE c.network=n.network),
        '{}'::jsonb) AS changes
    FROM (VALUES ('ethereum'),('matic')) n(network)
)
SELECT bool_and(coalesce(
           p.catalogue_block=c.projected_through AND p.catalogue_generation=c.generation
           AND p.sale_block=s.block_number AND p.sale_generation=s.generation
           AND p.changes=n.changes AND $1::bigint IN (p.window_start,p.window_start+86400),
           false)) AS covered,
       jsonb_object_agg(n.network,n.changes)::text AS witness
FROM sources n LEFT JOIN shop.creator_rail_publication p USING(network)
LEFT JOIN shop.collection_projection c USING(network)
LEFT JOIN shop.sale_publication s USING(network)
