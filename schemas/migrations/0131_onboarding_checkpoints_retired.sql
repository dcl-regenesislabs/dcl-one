-- Record the checkpoint retirement without deleting existing progress.
-- The explicit release runs after all old readers and writers have stopped.
COMMENT ON TABLE explore_api.mirror_passes IS NULL;
