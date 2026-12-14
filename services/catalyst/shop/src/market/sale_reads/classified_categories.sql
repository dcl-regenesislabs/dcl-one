, classified_categories AS (
    SELECT a.*,coalesce(a.category,CASE WHEN a.network='ethereum' AND a.item_id IS NULL AND EXISTS (
        SELECT FROM v1_item_evidence v WHERE (v.network,v.block_number,v.log_index,v.ordinal)=
          (a.network,a.block_number,a.log_index,a.ordinal)) THEN 'wearable' END) AS sale_category
    FROM categorized_assets a
)
