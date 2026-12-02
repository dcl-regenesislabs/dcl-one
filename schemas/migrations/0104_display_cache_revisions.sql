-- Install revision functions before the additive object pass creates their
-- singleton tables and new statement triggers. No existing rows are rewritten.

CREATE OR REPLACE FUNCTION worlds.advance_index_revision() RETURNS trigger AS $$
BEGIN
    INSERT INTO worlds.index_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = worlds.index_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION credits.advance_packs_revision() RETURNS trigger AS $$
BEGIN
    INSERT INTO credits.packs_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = credits.packs_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION shop.advance_picks_revision() RETURNS trigger AS $$
BEGIN
    INSERT INTO shop.picks_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = shop.picks_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION camera_reel.advance_withheld_revision() RETURNS trigger AS $$
BEGIN
    INSERT INTO camera_reel.withheld_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = camera_reel.withheld_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
