-- Whether the explorer map prices a LAND offer (`market::land_listing`,
-- version 2). The version-2 refresh rebuilds every row, so the column needs
-- no backfill. A database that predates the table gets it from the schema.
ALTER TABLE IF EXISTS shop.land_listing ADD COLUMN IF NOT EXISTS map_mana boolean;
