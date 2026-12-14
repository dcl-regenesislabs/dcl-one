-- The LAND on-sale offers' mint time, the newest order's key. Existing rows
-- take the default until the refresh rebuilds them at its new version;
-- readers of that version read live meanwhile. A database without the table
-- gets it whole from the object pass, after the steps.
ALTER TABLE IF EXISTS shop.land_listing
    ADD COLUMN IF NOT EXISTS minted_at bigint NOT NULL DEFAULT 0;
