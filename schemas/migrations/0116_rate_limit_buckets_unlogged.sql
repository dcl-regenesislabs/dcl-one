-- The shared rate limit buckets are disposable: a row lost re-opens one
-- budget once. Unlogged, a spend waits for no write-ahead log flush. The
-- table is rewritten under its exclusive lock, held until the migrate
-- transaction commits (the layout pass included); the step waits at most 5 s
-- for that lock and is skipped where the table is already unlogged. A spend
-- that waits past its deadline meanwhile is admitted on the process's own
-- budget, and its connection stays busy until the lock is released.
ALTER TABLE IF EXISTS ops.rate_limit_buckets SET UNLOGGED;
