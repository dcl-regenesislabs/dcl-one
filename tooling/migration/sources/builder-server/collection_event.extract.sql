SELECT e.id,
       e.collection_id,
       e.type,
       e.actor,
       e.actor_address,
       e.payload,
       e.created_at AT TIME ZONE 'UTC' AS created_at,
       -- The watermark: a collection imported late brings its older events with it.
       GREATEST(e.created_at, c.updated_at) AT TIME ZONE 'UTC' AS changed_at
FROM collection_events e
LEFT JOIN collections c ON c.id = e.collection_id
