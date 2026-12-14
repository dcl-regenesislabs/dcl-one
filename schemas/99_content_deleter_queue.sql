-- The deleter queue's triggers on content.deployments (the queue and its
-- functions: schemas/00_content.sql, "the deleter queue").
--
-- In a file of their own that sorts last, so `catalyst schema migrate`
-- creates them as the last statements of its transaction. CREATE TRIGGER
-- takes SHARE ROW EXCLUSIVE on content.deployments: it waits for every write
-- in flight, then holds every new write until the transaction commits.
-- Created last, it is held for the commit alone. The wait is bounded
-- (db/src/schema_migrate.rs, `create_trigger_bounded`).

CREATE TRIGGER deployments_deleter_pending_insert
    AFTER INSERT ON content.deployments
    REFERENCING NEW TABLE AS new_rows
    FOR EACH STATEMENT EXECUTE FUNCTION content.queue_deleter_pending();

-- A guard for a writer that does not exist today: no production UPDATE
-- clears a deleter or rewrites a row's pointers or type, so this never fires
-- (a flush or a drain that sets a deleter leaves NEW.deleter_deployment set).
CREATE TRIGGER deployments_deleter_pending_update
    AFTER UPDATE OF deleter_deployment, entity_pointers, entity_type ON content.deployments
    FOR EACH ROW
    WHEN (NEW.deleter_deployment IS NULL AND (OLD.deleter_deployment IS NOT NULL
          OR OLD.entity_pointers IS DISTINCT FROM NEW.entity_pointers
          OR OLD.entity_type IS DISTINCT FROM NEW.entity_type))
    EXECUTE FUNCTION content.queue_deleter_pending_row();
