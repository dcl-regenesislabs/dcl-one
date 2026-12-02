-- Replace installed revision bodies; the object pass installs the new triggers.
-- Existing no-argument triggers remain inert so stamped layouts upgrade atomically.

CREATE OR REPLACE FUNCTION worlds.advance_index_revision() RETURNS trigger AS $$
BEGIN
    IF TG_NARGS = 0 THEN RETURN NULL; END IF;
    -- Empty DML and unchanged updates never acquire the singleton row lock.
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        IF TG_TABLE_NAME = 'worlds' THEN
            IF NOT EXISTS (SELECT name, blocked_since FROM changed_new
                           EXCEPT ALL SELECT name, blocked_since FROM changed_old) THEN
                RETURN NULL;
            END IF;
        ELSE
            IF NOT EXISTS (SELECT world_name, entity_id, entity, parcels, created_at FROM changed_new
                           EXCEPT ALL SELECT world_name, entity_id, entity, parcels, created_at FROM changed_old) THEN
                RETURN NULL;
            END IF;
        END IF;
    END IF;
    INSERT INTO worlds.index_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = worlds.index_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION shop.advance_picks_revision() RETURNS trigger AS $$
BEGIN
    IF TG_NARGS = 0 THEN RETURN NULL; END IF;
    -- Empty DML and unchanged updates never acquire the singleton row lock.
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NOT EXISTS (SELECT to_jsonb(r) FROM changed_new r
                       EXCEPT ALL SELECT to_jsonb(r) FROM changed_old r) THEN
            RETURN NULL;
        END IF;
    END IF;
    INSERT INTO shop.picks_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = shop.picks_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION camera_reel.advance_withheld_revision() RETURNS trigger AS $$
BEGIN
    IF TG_NARGS = 0 THEN RETURN NULL; END IF;
    -- Empty DML and unchanged updates never acquire the singleton row lock.
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NOT EXISTS (SELECT to_jsonb(r) FROM changed_new r
                       EXCEPT ALL SELECT to_jsonb(r) FROM changed_old r) THEN
            RETURN NULL;
        END IF;
    END IF;
    INSERT INTO camera_reel.withheld_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = camera_reel.withheld_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION credits.advance_packs_revision() RETURNS trigger AS $$
BEGIN
    IF TG_NARGS = 0 THEN RETURN NULL; END IF;
    -- Empty DML and unchanged updates never acquire the singleton row lock.
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        IF NOT EXISTS (SELECT to_jsonb(r) FROM changed_new r
                       EXCEPT ALL SELECT to_jsonb(r) FROM changed_old r) THEN
            RETURN NULL;
        END IF;
    END IF;
    INSERT INTO credits.packs_revision (singleton, revision) VALUES (true, 1)
    ON CONFLICT (singleton) DO UPDATE SET revision = credits.packs_revision.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
