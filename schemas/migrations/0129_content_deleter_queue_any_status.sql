-- The deleter queue's two functions (schemas/00_content.sql, "the deleter
-- queue"), replaced in place with the bodies a fresh database is bootstrapped
-- with. The insert function queued only rows inserted with no deleter; the
-- drain's rule takes the nearest newer row of any status, so a row inserted
-- superseded can still supersede an older active row, and it is queued now.
-- A queue write that finds its entry there wrote nothing; it now writes a new
-- version of the entry (a new xmin), so a drain chunk that read the older
-- version, and deletes only the versions it read, leaves the entry for the
-- next chunk; the entry keeps its first queued_at. Replacing a function body takes no lock on content.deployments;
-- a binary still running fires the same triggers and so takes the new bodies
-- at once, which its drain reads as before. The drain's tests pin these bodies
-- to the bootstrap's.
CREATE OR REPLACE FUNCTION content.queue_deleter_pending() RETURNS trigger AS $$
BEGIN
    INSERT INTO content.deleter_pending (deployment)
    SELECT id FROM new_rows
    ON CONFLICT (deployment) DO UPDATE SET queued_at = content.deleter_pending.queued_at;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION content.queue_deleter_pending_row() RETURNS trigger AS $$
BEGIN
    INSERT INTO content.deleter_pending (deployment) VALUES (NEW.id)
    ON CONFLICT (deployment) DO UPDATE SET queued_at = content.deleter_pending.queued_at;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
