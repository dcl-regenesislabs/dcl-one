-- Install the authority functions before the canonical object pass adds their trigger.
-- Scene-host admission reads the retained revision without claiming Comms work.
CREATE OR REPLACE FUNCTION worlds.scene_host_access_revision(world_key text) RETURNS uuid
LANGUAGE plpgsql SET lock_timeout = '500ms' AS $$
DECLARE current_revision uuid;
BEGIN
    SELECT revision INTO current_revision FROM social.world_access_rechecks WHERE world_name = world_key;
    RETURN current_revision;
END;
$$;

-- Direct SQL and mirror changes invalidate secret admissions in the same commit.
CREATE OR REPLACE FUNCTION worlds.queue_host_access_change() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO social.world_access_rechecks(world_name, changed_at)
        VALUES (NEW.name, timezone('UTC', clock_timestamp()))
        ON CONFLICT(world_name) DO UPDATE SET revision = gen_random_uuid(),
            changed_at = timezone('UTC', clock_timestamp()), next_attempt_at = timezone('UTC', now());
    PERFORM pg_notify('world_authority', 'world:' || left(NEW.name, 1000));
    RETURN NULL;
END;
$$;
