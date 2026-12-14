-- Record the numeric items seen by this exact classification statement, even
-- when the sale currently produces no key. The absence proof of a concurrent
-- catalogue writer for any such item must be checked again after this commit.
, stamped_items AS (
    INSERT INTO shop.sale_category_item_epoch AS e(network,bucket,generation)
    SELECT DISTINCT network,shop.sale_category_item_bucket(contract_address,item_id),1
    FROM scoped_assets WHERE item_id IS NOT NULL AND price>0
    ON CONFLICT (network,bucket) DO UPDATE SET generation=e.generation+1
)
