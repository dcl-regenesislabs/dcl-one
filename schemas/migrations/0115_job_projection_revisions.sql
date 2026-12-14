ALTER TABLE explore.event ADD COLUMN IF NOT EXISTS recurrence_checked_at timestamp without time zone;

CREATE OR REPLACE FUNCTION meta.advance_projection_revision() RETURNS trigger AS $$
DECLARE changed boolean;
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NOT EXISTS (SELECT FROM changed_new) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'DELETE' THEN
        IF NOT EXISTS (SELECT FROM changed_old) THEN RETURN NULL; END IF;
    ELSIF TG_OP = 'UPDATE' THEN
        -- The projection columns are fixed by the trigger's DDL. Restamping a
        -- mirror's fetch time leaves its served contents and revision alone.
        EXECUTE format('SELECT EXISTS (SELECT %1$s FROM changed_new EXCEPT ALL SELECT %1$s FROM changed_old)', TG_ARGV[1]) INTO changed;
        IF NOT changed THEN RETURN NULL; END IF;
    END IF;
    INSERT INTO meta.projection_revisions (name, revision) VALUES (TG_ARGV[0], 1)
    ON CONFLICT (name) DO UPDATE SET revision = meta.projection_revisions.revision + 1;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
