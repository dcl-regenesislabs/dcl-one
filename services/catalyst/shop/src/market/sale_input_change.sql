WITH version AS (
    SELECT c.network,c.indexer,coalesce($3,c.sale_input_epoch) AS previous_epoch,
           c.sale_input_epoch AS epoch,c.sale_history_revision AS revision,
           array_position($6::text[],c.indexer) AS slot
    FROM shop.chain_cursor c WHERE c.indexer=$1 AND c.network=$2
), span AS (
    SELECT v.*,p.base_epoch,p.base_revision,p.through_block,p.through_hash,
           (p.end_epoch,p.end_revision)=(v.previous_epoch,v.revision-1)
               AND (p.base_epoch,p.base_revision)=(m.input_epochs[v.slot],m.input_revisions[v.slot]) AS linked
    FROM version v JOIN shop.sale_publication m USING(network)
    -- Keep the earliest observation even across an older writer's revision
    -- gap. A gap prevents linking versions but cannot erase contrary hashes.
    LEFT JOIN shop.sale_input_change p ON (p.indexer,p.network)=(v.indexer,v.network)
        AND (p.end_epoch IS DISTINCT FROM m.input_epochs[v.slot] OR p.end_revision > m.input_revisions[v.slot])
), saved AS (
    INSERT INTO shop.sale_input_change AS pending
        (network,indexer,base_epoch,base_revision,end_epoch,end_revision,through_block,through_hash)
    SELECT network,indexer,CASE WHEN linked THEN base_epoch ELSE previous_epoch END,
           CASE WHEN linked THEN base_revision ELSE revision-1 END,
           epoch,revision,least(through_block,$4::bigint),
           CASE WHEN through_block < $4 THEN through_hash
                WHEN through_block = $4 AND $5 IS NULL THEN through_hash
                WHEN through_block = $4 AND through_hash IS DISTINCT FROM $5 THEN NULL
                ELSE $5 END
    FROM span
    WHERE $5 IS NOT NULL OR through_block <= $4
    ON CONFLICT (network,indexer) DO UPDATE SET
        base_epoch=excluded.base_epoch,base_revision=excluded.base_revision,
        end_epoch=excluded.end_epoch,end_revision=excluded.end_revision,
        through_block=excluded.through_block,through_hash=excluded.through_hash
    WHERE pending.through_hash IS NOT NULL
    RETURNING network,indexer,through_hash
)
-- An older accounting binary only reads sale_dirty_from. It must also
-- discard the prefix when two observations disagree at the same height.
UPDATE shop.chain_cursor c SET sale_dirty_from=0
FROM saved WHERE (c.network,c.indexer)=(saved.network,saved.indexer)
  AND saved.through_hash IS NULL AND c.sale_dirty_from IS DISTINCT FROM 0
