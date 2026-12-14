SELECT x.address, d.entity_id,
       NULLIF(trim(d.entity_metadata->'v'->'avatars'->0->>'name'), '') AS name,
       d.entity_metadata->'v'->'avatars'->0->'avatar'->'snapshots'->>'face256' AS face,
       -- The profile name's NAME held by the creator, spelled exactly as deployed.
       -- Probed by owner on nft_named_owner_idx, which holds NAMEs only: a creator's
       -- other NFTs are never read. Not by label: PostgreSQL keeps no statistics
       -- for a partial expression index, so lower(ens_subdomain) = ... is priced at
       -- 0.5% of shop.nft, and loses to a pass over this whole index per creator.
       EXISTS (
           SELECT FROM shop.nft n
           WHERE n.owner = x.address AND n.ens_subdomain IS NOT NULL
             AND n.ens_subdomain = d.entity_metadata->'v'->'avatars'->0->>'name'
       ) AS claimed
FROM unnest($1::text[]) x(address)
JOIN content.active_pointers ap ON ap.pointer = x.address
JOIN content.deployments d ON d.entity_id = ap.entity_id
WHERE EXISTS (SELECT FROM shop.items i WHERE lower(i.creator) = x.address
                AND i.search_is_collection_approved)
