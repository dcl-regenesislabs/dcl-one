# Fleet operator controls and observations

- Status: Accepted
- Date: 2026-12-01

## Decision

Content owns typed PostgreSQL singleton rows for sync intent, snapshot rebuild
generations and the deployment-cache epoch. Operator mutations and their audit
records commit in one transaction. Starting a process or repeating migration
does not reset these rows. Missing or unavailable authority refuses new operator
requests and sync work. Public response caches retain their independent TTL.

Any API replica can persist pause, resume, force or snapshot rebuild intent,
including one without a local worker. Responses acknowledge queued intent and
identify local observations separately; they do not claim that a worker has
already applied it. Sync and snapshot controls retain their exemption from the
operator data-write switch: authenticated operators on a writes-off API replica
can change fleet-wide intent that survives restarts. Atomic audit remains required.
Cache flush remains gated by that switch. Mutations and authority reads use bounded
SQL transactions with local lock, statement and idle-transaction timeouts as well
as client deadlines. If COMMIT begins but its result is unavailable, the response
reports an unknown outcome and the durable status endpoint to consult before retrying.

Sync reads current intent before admitting each new pointer-changes fetch and
snapshot pass. A successful read authorizes that work; previously admitted work
may finish, including the remaining queued downloads of an admitted snapshot
pass. Pause and force survive leader changes. Force resumes sync and wakes
its backoff through revision polling; it does not request a separate full rebuild.
Waiting controls poll at one-second intervals, with bounded SQL reads and
cancellation. No notification connection is required for this authority path.

Snapshot requests increment a generation. A successful pass acknowledges only
the generation it captured, through the current lease connection when leased.
Failure, cancellation or lease loss leaves the request pending; a request arriving
during a pass remains pending for a later pass. The existing generator tick and
readiness gate determine when work starts. Failed passes or acknowledgments retain their 15-minute
retry cooldown (or the configured interval, if shorter), including new requests
received during that cooldown. Restarting the generator resets its local cooldown.
Intentional sync pauses end streams cleanly without failure counters or retry-delay
growth; bootstrap keeps its incomplete phase until it resumes and finishes.

Content response-cache keys include the process's monotonically observed epoch.
A non-leased one-second job refreshes it on every serve, including API-only
replicas; the healthy propagation target is at most five seconds. A successful
local flush installs its committed epoch immediately. Old refreshes cannot regress
it. A read already admitted may finish under its old epoch but cannot populate
the new epoch's keys. Cache hits do not borrow SQL connections; blocked or failed
refreshes preserve hits within the existing five-second payload TTL. Cache size,
lifetime and public failure envelopes remain unchanged. This epoch is bounded
read-cache invalidation, not authorization.

The root operator plane publishes one bounded job snapshot per process
incarnation every five seconds, including API-only processes. API and HTML read
these shared observations and show process identity, sample time and staleness.
Job state is separate from lease evidence: sampled backend identity and exact
advisory-lock keys are compared with PostgreSQL's current lock view. A recent
heartbeat does not grant ownership, and a matching lock is only a point-in-time
observation. Missing visibility is reported as unknown or unavailable. The jobs API and page
also expose durable sync intent, requested/completed snapshot generations, cache
epoch and the Worlds cleanup observation. A pending generation with no enabled,
ready worker remains visibly pending; no worker availability is inferred from a
queued response. The jobs API returns one row per process and job, reports limits
and staleness, and returns 503 on database failure.

Worlds records the latest partial-upload cleanup attempt, its outcome and the
last successful completion separately. Database time and the runner's recorded
interval determine retry estimates across replicas. Older attempts cannot
replace newer attempt status; failed or deferred work does not advance success.
`Retry-After` remains an estimate, including after manual cleanup or failover.
The attempt generation guards stale completion; start/finish, outcome, interval
and last success appear in operator diagnostics. If the hint's SQL read fails,
the existing held connection is sufficient: the 429 decision remains and uses
a full configured expiry plus cleanup interval as a conservative estimate. The
read requires the existing transaction and installs local SQL timeouts, so a
blocked diagnostic query cannot hold the upload session through its release.

## Note: place rebuild requests (pending decision)

This note records what the code does now; it does not change the decision
above. The owner has not yet decided whether place rebuild requests follow it.
The place catalogue rebuild requests (`POST /admin/api/places/rebuild` and
`POST /admin/api/places/rebuild-world`, described in
[places](../../services/catalyst/docs/places.md#rebuilding-on-demand)) keep a
requested and a completed generation like snapshot rebuilds, and the jobs API
and page show them as `placeRebuildIntent`. They depart from the decision in
two ways:

- They are gated by the operator data-write switch (`OPS_WRITES_ENABLED`): with
  writes off both answer 503 `writes-disabled`, while sync and snapshot
  controls are exempt from that switch.
- When no process holds the `places-derive` lease and the answering process
  does not run that job, both answer 503 `place-derive-not-running` and
  nothing is persisted or audited. The decision instead has any replica
  persist intent, including one without a local worker, and keeps a
  generation with no ready worker visibly pending.

## Consequences

The changes use existing PostgreSQL pools, workers and leases. There is no new
service, scheduler, transport or pool. Jobs observations become eligible for
pruning after 24 hours; each publication deletes at most 128 eligible rows, so
older rows may remain while publishers are stopped or catching up. Responses
and individual snapshots have explicit limits and report truncation. Samples
become stale after 30 seconds. These
intervals are configured behavior, not measured availability guarantees.

Authorization reads add database work to peer-fetch paths; epoch refresh adds
one bounded read per process per tick, independent of public cache-hit volume.
Production latency, throughput and database load require measurement. New
tables are installed by the additive schema pass. Older binaries continue to
use local controls, so drain them before relying on shared behavior. A previous
process's unpersisted intent cannot be recovered automatically.
