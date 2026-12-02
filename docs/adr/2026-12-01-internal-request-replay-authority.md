# Durable internal request replay exclusion

Status: accepted

## Context

Pulse room-authority requests and message-router token requests authenticate a
peer with a dedicated HMAC key. A process-local nonce cache cannot exclude the
same signed request sent to different serve replicas or after a process restart.

## Decision

The gatekeeper verifies the exact signed bytes before asking
`shared::signed_replay` to consume the nonce through the existing serve pool.
PostgreSQL owns two fixed route domains: `pulse-room-authority-v1` and
`message-router-token-v1`. Domains survive process and source restarts, key
rotation, deployment-audience changes and router-identity changes. Deployments
sharing a database share each domain's capacity. Different routes remain
independent. No key, signature, body or bearer credential is persisted.

A hash-named PostgreSQL function locks the domain row, reads the database clock,
deletes up to 1,024 expired nonces, checks freshness and capacity, inserts the
nonce and updates accounting. The caller sends the function and its `SET LOCAL`
deadlines in one simple-query message, which PostgreSQL commits as one implicit
transaction. The scope lock is never held across a client round trip.
Cleanup selects at most 1,024 ordered expiry-index entries and deletes their
physical row locations within that same statement. The function disables
sequential and bitmap scans only for its own execution: fresh or stale statistics
must not turn a small deletion batch into a whole-table scan or sort. PostgreSQL
restores the caller's planner settings after success or error; no row location
is persisted or reused by another statement.

The primary key excludes duplicate `(scope, nonce)` values. The same transaction
maintains the domain's row count and greatest observed database second.
The caller drains every result through PostgreSQL's final `ReadyForQuery`, after
implicit commit, before allowing downstream work. Receiving the function's result
row alone does not permit work. Database errors, timeouts and
unknown commit outcomes refuse admission. A downstream failure still consumes
the nonce; a legitimate retry signs a fresh request, as the callers already do.

Freshness uses integer PostgreSQL seconds, with inclusive skew of five seconds
for Pulse and thirty seconds for the router. Retention is eleven and sixty-one
seconds from acceptance respectively, covering both edges and the final valid
second. Expiry and freshness use the same time after acquiring the lock. The
persisted clock high-water mark prevents a clock rollback from reopening an
expired request; callers may be refused until the clock catches up.

Capacity is 262,144 Pulse nonces and 1,024 router nonces for the entire database.
The two authority rows remain permanently. Expired nonce rows are removed during
verified admission; unswept rows still count toward capacity and exclude reuse.
Idle retention stays bounded by the same caps. Capacity never evicts a live nonce. The helper has a 500 ms deadline and 400 ms database
lock and statement timeouts; Pulse also retains its request deadline.

## Consequences

The signature format, routes, wire responses and downstream authority checks
remain unchanged. Token issuance and lease operations now require the shared
PostgreSQL authority. The SQL batch formats only a fixed route scope, hex-encoded
nonce and parsed integer timestamp; arbitrary request strings never enter SQL.
Serializing admission per route adds database work and contention. One server
execution removes network waits while holding the scope row; operating capacity
still requires measurement with the deployment's database latency and pool. Capacity and deadline
exhaustion fail closed, so fleet scale may require a separately reviewed policy
change. There is no production fallback to local memory.

Pulse renews each peer/room lease approximately once per second and permits 128
concurrent requests. Its 16,384-lease limit bounds storage; it is not a measured
throughput guarantee. The opt-in load scenario exercises signed joins, renewals
and releases with a 60-connection shared pool, unrelated reads, join/release
churn, synchronized and staggered arrivals, and measured database round-trip
latency. Its always-allow policy isolates authority work; results cannot establish
whole-stack or production room capacity. Rollout requires a measured envelope
that preserves leases across multiple retention windows, including expiry cleanup.
The measured native macOS/PostgreSQL 18.6 handler scenarios retained all 128
members for 24 seconds with empty and full expired backlogs, at observed SQL
RTT medians from 1.205 to 14.596 ms. Request p99 ranged from 10.772 to 445.255 ms.
The [database workload](../../DATABASE.md#internal-signed-request-replay-workload)
records the exact cases. Actual Pulse/LiveKit and larger populations remain
unverified.



The bootstrap defines the new operational tables and hash-named function. The missing-object pass of
`catalyst schema migrate` adds them on existing databases without rewriting
application rows. The importer owns neither table. Stop admission on every old
replica, migrate, wait at least sixty-one seconds from the last old admission,
and start only the new replicas. Mixed versions do not provide fleet exclusion.
Rollback uses the same closed-admission interval and relinquishes the fleet
replay guarantee if the older binary is restored.

Process restart assumes committed database state survives. After a database
restore that can lose committed admissions, keep these routes closed for at
least sixty-one seconds and establish a synchronized database clock before
reopening. Do not reset the database or clear active nonce rows during rollout.
