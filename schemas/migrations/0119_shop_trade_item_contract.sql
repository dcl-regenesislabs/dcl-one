CREATE OR REPLACE FUNCTION shop.note_trade_listing_asset_details_moved() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    -- The listing already reads the contract from the parent asset. Filling
    -- its copy on the item detail leaves the projected leg unchanged.
    IF TG_TABLE_NAME = 'trade_assets_item' THEN
        IF NOT EXISTS (SELECT FROM old_rows o FULL JOIN new_rows n USING (asset_id)
                       WHERE o.item_id IS DISTINCT FROM n.item_id) THEN
            RETURN NULL;
        END IF;
    END IF;
    IF (SELECT count(*) FROM (SELECT 1 FROM new_rows LIMIT 10001) x) > 10000 THEN
        INSERT INTO shop.trade_listing_dirty (network, kind) VALUES ('ethereum', 'rebuild'), ('matic', 'rebuild');
    ELSE
        INSERT INTO shop.trade_listing_dirty (network, kind, asset_id)
        SELECT n.network, 'asset', w.asset_id
        FROM (SELECT o.asset_id FROM old_rows o UNION SELECT n.asset_id FROM new_rows n) w
        CROSS JOIN (VALUES ('ethereum'), ('matic')) AS n(network);
    END IF;
    RETURN NULL;
END;
$$;

-- The composite reference keeps the indexed item key in step with parent edits.
ALTER TABLE shop.trade_assets ADD CONSTRAINT trade_assets_id_contract_key UNIQUE (id, contract_address);
ALTER TABLE shop.trade_assets_item ADD COLUMN IF NOT EXISTS contract_address varchar(42) NOT NULL DEFAULT '';
UPDATE shop.trade_assets_item i SET contract_address = a.contract_address
    FROM shop.trade_assets a WHERE a.id = i.asset_id AND i.contract_address IS DISTINCT FROM a.contract_address;
ALTER TABLE shop.trade_assets_item ALTER COLUMN contract_address DROP DEFAULT;
ALTER TABLE shop.trade_assets_item ADD CONSTRAINT trade_assets_item_parent_contract
    FOREIGN KEY (asset_id, contract_address) REFERENCES shop.trade_assets (id, contract_address)
    ON DELETE CASCADE ON UPDATE CASCADE;
