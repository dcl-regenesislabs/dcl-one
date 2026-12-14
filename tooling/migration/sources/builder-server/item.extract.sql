SELECT i.id,
       i.collection_id,
       i.eth_address,
       i.name,
       i.description,
       i.thumbnail,
       w.video,
       i.type,
       i.rarity,
       i.price,
       i.beneficiary,
       CASE WHEN d.draft THEN coalesce((
           SELECT ('{' || string_agg(to_json(f.key)::text || ':' || CASE
               WHEN f.key = 'representations' AND json_typeof(f.value) = 'array' THEN (
                   SELECT '[' || coalesce(string_agg(CASE WHEN json_typeof(r.value) = 'object' THEN (
                       SELECT '{' || coalesce(string_agg(to_json(rf.key)::text || ':' || CASE
                           WHEN rf.key = 'contents' AND json_typeof(rf.value) = 'array' THEN (
                               SELECT '[' || coalesce(string_agg(n.value::text, ',' ORDER BY n.at), '') || ']'
                               FROM json_array_elements(rf.value) WITH ORDINALITY n(value, at)
                               WHERE json_typeof(n.value) = 'string'
                                 AND (n.value #>> '{}') IN (SELECT json_object_keys(k.contents)))
                           ELSE rf.value::text END, ',' ORDER BY rf.at), '') || '}'
                       FROM json_each(r.value) WITH ORDINALITY rf(key, value, at))
                   ELSE r.value::text END, ',' ORDER BY r.at), '') || ']'
                   FROM json_array_elements(f.value) WITH ORDINALITY r(value, at))
               ELSE f.value::text END, ',' ORDER BY f.at) || '}')::json
           FROM json_each(CASE WHEN json_typeof(i.data) = 'object' THEN i.data END) WITH ORDINALITY f(key, value, at)
       ), i.data) ELSE i.data END AS data,
       i.metrics,
       i.utility,
       i.mappings::jsonb AS mappings,
       CASE
           WHEN c.third_party_id IS NOT NULL AND c.urn_suffix IS NOT NULL AND i.urn_suffix IS NOT NULL
               THEN c.third_party_id || ':' || c.urn_suffix || ':' || i.urn_suffix
           WHEN c.third_party_id IS NULL AND c.is_published AND c.contract_address IS NOT NULL
                AND i.blockchain_item_id IS NOT NULL
               THEN 'urn:decentraland:matic:collections-v2:' || lower(c.contract_address) || ':' || i.blockchain_item_id
       END AS urn_suffix,
       i.blockchain_item_id,
       (c.third_party_id IS NULL AND c.is_published IS TRUE AND c.contract_address IS NOT NULL
        AND i.blockchain_item_id IS NOT NULL) AS is_published,
       i.total_supply,
       i.local_content_hash,
       ic.content_hash,
       i.created_at AT TIME ZONE 'UTC' AS created_at,
       i.updated_at AT TIME ZONE 'UTC' AS updated_at,
       ARRAY(SELECT f.value FROM json_each_text(k.contents) f
             UNION SELECT w.video WHERE w.video IS NOT NULL) AS named_hashes,
       -- The watermark: the item, its collection and its newest curation, which the row derives from.
       GREATEST(i.created_at, i.updated_at, c.updated_at, ic.created_at, ic.updated_at) AT TIME ZONE 'UTC' AS changed_at
FROM items i
CROSS JOIN LATERAL (
    SELECT CASE WHEN json_typeof(i.contents) = 'object' THEN i.contents ELSE '{}'::json END AS contents
) o
LEFT JOIN collections c ON c.id = i.collection_id
LEFT JOIN LATERAL (
    SELECT content_hash, created_at, updated_at
    FROM item_curations
    WHERE item_id = i.id
    ORDER BY created_at DESC, id DESC
    LIMIT 1
) ic ON true
CROSS JOIN LATERAL (SELECT i.blockchain_item_id IS NULL AND ic.content_hash IS NULL AS draft) d
CROSS JOIN LATERAL (
    SELECT coalesce(json_object_agg(f.key, f.value ORDER BY f.at), '{}'::json) AS contents
    FROM json_each_text(o.contents) WITH ORDINALITY f(key, value, at)
    WHERE NOT (d.draft AND (right(f.key, 1) = '/' OR f.value = 'bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku'))
) k
CROSS JOIN LATERAL (
    SELECT CASE WHEN i.video = 'video.mp4' THEN NULLIF(k.contents->>'video.mp4', '') ELSE NULLIF(i.video, '') END AS video
) w
WHERE NOT EXISTS (
    SELECT 1
    FROM json_object_keys(k.contents) AS f(file)
    WHERE f.file = '' OR char_length(f.file) > 256 OR position('\' in f.file) > 0
)
