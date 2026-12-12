-- The blob tree that holds each evidence slot's bytes. Existing slots keep
-- 'content', the common tree they were written to, so their reads and the
-- collector's references do not change; an operator's copy-and-verify pass
-- switches them to 'report-evidence' one hash at a time. A constant default
-- adds the column without rewriting the table; a database without the table
-- gets it, column and check included, from the object pass.
ALTER TABLE IF EXISTS social.player_report_evidence
    ADD COLUMN IF NOT EXISTS storage_namespace text NOT NULL DEFAULT 'content'
        CONSTRAINT player_report_evidence_namespace_check
        CHECK (storage_namespace IN ('content', 'report-evidence'));
