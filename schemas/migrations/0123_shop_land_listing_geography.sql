-- The LAND on-sale offers' geography. Existing rows take the defaults until
-- the refresh rebuilds them at its new version; readers of that version read
-- live meanwhile. A database without the table gets it whole from the object
-- pass, after the steps.
ALTER TABLE IF EXISTS shop.land_listing
    ADD COLUMN IF NOT EXISTS distance_to_plaza smallint NOT NULL DEFAULT -1,
    ADD COLUMN IF NOT EXISTS adjacent_to_road boolean NOT NULL DEFAULT false;
