# Durable internal request replay exclusion

Status: accepted

## Context

Pulse room-authority requests and message-router token requests authenticate a
peer with a dedicated HMAC key. A process-local nonce cache cannot exclude the
same signed request sent to another serve replica or after process restart.

## Decision

The gatekeeper verifies the exact signed bytes before asking
`shared::signed_replay` to consume the nonce through the existing serve pool.
PostgreSQL owns two fixed route domains, `pulse-room-authority-v1` and
`message-router-token-v1`, shared across replicas, keys, audiences and identities.
The `(scope, nonce)` primary key excludes duplicate nonces. No credential,
signature or request body is persisted.

Admission locks one deterministic nonce partition. Pulse has 256 partitions of
1,024 entries; the router has 16 partitions of 64. The first byte of SHA-256 of
the canonical 16-byte nonce, modulo the domain's partition count, selects the
partition. The caller cannot supply a partition. This mapping remains fixed
across restarts and key or audience changes; changing it requires an explicit
migration preserving every nonce's exclusion and clock floor.

Each partition maintains its exact retained count and greatest effective database
second. Freshness and expiry use the greater of that floor and the database clock
read after acquiring the partition lock. Known stale or seen requests refuse
without cleanup or accounting writes. Fresh requests recheck under the lock,
sweep at most 1,024 expired entries through the partition expiry index, and
atomically record any deletion, insertion and required clock advance. Planner
settings local to the function prevent an unbounded scan before the cleanup
limit. Physical row locations are used only within that statement.

The caller sends deadline settings and the hash-named function in one
simple-query message. It drains all results through PostgreSQL's final
`ReadyForQuery`, after implicit commit, before permitting downstream work.
A result row alone, timeout, cancellation or uncertain commit never authorizes
work. A downstream failure consumes the nonce; a retry signs a new request.
There is no production fallback to process memory.

SQL freshness is inclusive at five seconds for Pulse and thirty seconds for the
router. Retention lasts eleven and sixty-one seconds respectively. Every
partition inherits the old domain clock floor during upgrade, including empty
partitions. Later floor advances are partition-specific: a nonce always returns
to the same partition, whose persisted floor prevents a deleted request from
becoming fresh after clock rollback.

After signature verification, a wider application-clock filter rejects timestamps
more than 65 seconds away for Pulse or 90 seconds for the router before SQL.
This filter only refuses; SQL still decides acceptance. Application clock faults
can conservatively refuse legitimate requests. Pulse checks a malformed header
as invalid and a well-formed bad signature as unauthorized, even when its
timestamp is stale; both refusals retain HTTP 401. Routes and signed encodings
remain unchanged, but freshness now depends on the database clock and its floor.

The replay transaction has a 500 ms client deadline and 400 ms server lock and
statement limits. Pulse retains its aggregate 650 ms server deadline and its
caller's 750 ms limit. Giving every phase a new full deadline would exceed that
caller contract. The router admits at most 16 concurrent handlers per serve
without a permit queue and bounds body reading to 500 ms; exhaustion returns
503 and a body timeout returns 408.

## Consequences

The retained-row caps remain exactly 262,144 for Pulse and 1,024 for the router.
A partition can fill while others have space, so the total is an upper bound,
not guaranteed usable capacity for arbitrary nonce distributions. Both callers
generate cryptographically random nonces. Expired unswept entries still count;
no live entry is evicted to admit another request. Logical row limits do not
bound dead tuples, indexes, WAL or long-running snapshot retention.

Independent partitions remove the route-wide commit lock, but database, policy,
pool and network costs still constrain throughput. Pulse renews approximately
once per second with 128 authority jobs. Its 16,384-lease storage bound is not a
supported renewal-rate claim. The full signed-handler measurement must use the
actual 750 ms request deadline, multiple retention windows, unrelated queries,
churn and database delays, and report failures as well as successful envelopes.
Local measurements do not establish production placement or LiveKit capacity.

Bootstrap and the missing-object pass create the partition table and expiry
index. Before first initialization, migration locks the original authority and
nonce tables against writers. One transaction initializes every partition from
retained facts and the old floor. Inconsistent accounting or any partition above
its quota aborts the entire installation, preserving existing data. Reapplying
migration does not reseed an initialized table.

Cutover closes both routes and their callers, drains old transactions and waits
at least 61 seconds after the last old admission. Only new replicas may reopen.
If expired legacy entries prevent initialization, bounded maintenance through
the installed old authority function can retire safely expired entries before
retrying migration. It must refuse the maintenance request and must never run
after partition initialization. The exact guarded procedure is documented in
[the database workload](../../DATABASE.md#internal-signed-request-replay-workload).
A mixed-version deployment is unsupported.

A forward clock jump is recovered without lowering floors: synchronize the
clock and wait for the retained time boundary. Expiry cleanup may need to wait
until stored expiry values are reached, beyond the ordinary cutover interval.
A 61-second wait alone does not make a floor reset safe. A faster cryptographic
key or epoch cutover requires separate review and is not this recovery procedure.
Database restore that can lose committed admissions requires both routes and
callers closed, drained old writers, a synchronized clock and at least 61 seconds
after the last old admission before reopening. Retained future floors and expiry
boundaries still apply. No database reset or manual nonce row deletion is part
of rollout.
