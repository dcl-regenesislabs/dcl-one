-- A catalogue or factory discovery reopens Issue repair even behind a saved
-- exclusion: an issuer's lowest owed line (`shop.store_sale_issue_owed`,
-- kept by the triggers of the lines, the catalogue and the factory log) at
-- or below the cutoff withholds. A rewind of the factory cursor clips its
-- attested prefix: the unchecked lines above it, through the cutoff, are the
-- two ends of `store_sale_unmatched` in that range.
SELECT EXISTS (SELECT 1 FROM shop.store_sale_issue_owed o WHERE o.first_block <= $1),
       (SELECT min(l.block_number) FROM shop.store_sale_line l
        WHERE l.issue_log IS NULL AND NOT l.issue_checked AND l.block_number > p.through AND l.block_number <= $1),
       (SELECT max(l.block_number) FROM shop.store_sale_line l
        WHERE l.issue_log IS NULL AND NOT l.issue_checked AND l.block_number > p.through AND l.block_number <= $1)
FROM (SELECT coalesce((SELECT sale_verified_through FROM shop.chain_cursor
        WHERE indexer='collections' AND network='matic' AND chain_id=137 AND full_history
          AND sale_input_version=$2),-1) AS through) p
