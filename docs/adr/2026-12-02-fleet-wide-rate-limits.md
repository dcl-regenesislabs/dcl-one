# Fleet-wide rate limits

- Status: Accepted
- Date: 2026-12-02

## Context

A node runs one primary `catalyst serve` and any number of API replicas over one
PostgreSQL database, and the gateway spreads API requests over all of them. Most
abuse limits are token buckets in process memory (`shared::limits::RateLimiter`),
so each process grants the whole budget and an identity gets it once per process.
The friendship and block limits and the partial upload byte limits already count in
SQL and are unaffected.

Some limits protect a person-to-person path: direct messages, key-package claims
and the sockets that carry presence. A limit that fails closed there stops players
from reaching each other.

## Decision

A limit on what one identity may do is one budget for the node. A limit that
protects one process's memory or threads stays per process.

**Shared buckets.** `shared::fleet_limit::FleetLimiter` is a token bucket with the
capacity and refill of the in-process limiter it replaces. It has two tiers:

1. The process's own bucket answers first, at the full budget. A flood past one
   process's budget is refused in memory and causes no database work.
2. A spend the first tier admits is charged to `ops.rate_limit_buckets`, one row per
   limit and key holding the time the bucket is full again. One conditional upsert
   on the primary key charges it on the row version it locked, so concurrent
   processes share the budget exactly. A refused spend leaves the row as it was.
   The database clock supplies the time.

A caller may refund a spend whose work did not land; the refund returns only the
part that has not refilled.

A request never waits for a second connection of the pool while it holds one. It
spends before it takes its own connection, or on that connection outside its
transaction (`reserve_on`, `refund_on`): a charge made inside a transaction would
be undone with it. A refund that cannot use the request's connection runs in a
task (`refund_in_background`).

**One table for every area.** `ops` owns `ops.rate_limit_buckets`. A limit names
its rows with a fixed scope, and the area that owns the limit owns that scope's
keys. A leased job, `fleet-rate-limit-sweep`, deletes full buckets, which mean the
same as no row.

**Continuity.** The shared tier never refuses or delays a request for a reason other
than the budget. A spend waits at most 250 ms for the store, pool wait included;
on an error or a missed deadline the process's own answer stands and
`fleet_rate_limit_store_unavailable_total` counts it. The worst case of a store
outage is the per-process behaviour. Connection paths take no shared bucket: the
archipelago socket, gatekeeper admission and credential minting, Pulse, the message
router and the Social socket handshakes.

**A key the shared tier refuses keeps its local charge**, so repeated attempts are
refused in memory until that process's bucket refills. Those attempts were over the
node's budget.

## Consequences

- An admitted request on a limited route costs one upsert on a hot row. The table
  is unlogged: logged, a spend waited for the write-ahead log flush, which was
  most of its cost and made spends on one busy key queue past the store's deadline
  (`DATABASE.md`, "Shared rate limit buckets", has the measurement). The table is
  empty after a database crash or a failover, which re-opens every budget once:
  a promoted replica starts with no buckets.
- A refused spend still locks its row, so it costs a statement and a small
  write even though the bucket does not move. The process's own tier refuses
  most repeats before they reach the database.
- Buckets are disposable. Losing the table's rows re-opens every budget once.
- With one process the two tiers hold the same bucket and the shared tier refuses
  nothing the local one admits, apart from clock differences of the refill.
- A key longer than 512 bytes is bounded by the local tier alone.
- `fleet_rate_limit_shared_denials_total` counts the spends only the shared tier
  refused: the allowance the node gave away before this decision.

## What stays per process

- Budgets that bound one process's memory, files or threads, such as the upload
  admission totals and render slots.
- In-flight and concurrency limits per client, and limits on read routes, where a
  database write per request is not justified. These divide by a configured count
  of API processes, and the divided value is a ceiling because the gateway does not
  pin a client to a process. The count is `FLEET_API_PROCESSES` (default 1), set on
  every `serve` process. A share rounds up and is never below 1, so with more
  processes than a limit has units the node's total is the process count. It
  divides charge lookups per wallet, and uploads and upload bytes in flight per
  client address; the byte share never goes below one maximum-size upload, so
  the default byte budget, which is one such upload, is whole in every process.
  A process that is down takes its share with it until it returns.
- The Cast presenter keeps its sessions in one process's memory. Only the primary
  mounts its route, as it does the archipelago socket, and the gateway sends
  `/cast-presenter-service`, `/ws` and the connector hosts' `/ws` to the primary
  (`GATEWAY_PRIMARY_UPSTREAMS`, one address),
  so its presentation cap and its one presentation per room hold for the node.
  Presentations stop while the primary is down.
- The Social socket cap per account (8, the oldest displaced) and the
  subscription bucket of `/social-rpc/v1/stream` stay in each process, and the
  gateway sends one client address to one process for `/social-rpc`. For a client
  on one network address the limits are then those of a single process. An
  account that connects from several addresses can reach as many processes and
  hold the limits in each; that is accepted, because the limits are per account,
  accounts are free, and what bounds a process's sockets is
  `WS_MAX_CONCURRENT_CONNECTIONS`. Processes do not announce socket claims to
  each other: over a bus that may drop a message, a lost release would close a
  live socket. A divided socket cap would refuse a person's own devices, and a
  divided subscription burst would refuse a reconnecting client's streams.
- Every `serve` keeps its own complete LiveKit occupancy reads at their cadence,
  because presence corrects missed room events from them
  ([World presence](2026-11-21-world-presence-counts-as-online.md)). The load on
  LiveKit is the per-process budget times the process count.

## Upstream reads

A read of an upstream that every process repeats is either made by one process
and shared through the database, or kept per process with its cost stated.

- **Social's DAPPS flags document.** One process fetches it under a lease and
  stores it; every process loads the stored document every 30 seconds. The flags
  service gets one request per refresh interval from the node. A process that
  does not hold the lease follows a new document up to 30 seconds later than the
  one that fetched it, which also delays a moderator removed from the flag by
  that much there. A process that takes the lease fetches at once, so losing the
  holder adds the takeover time to the document's age and not a second interval.
  A starting process fetches only when no stored document is younger than the
  interval, and does not replace one stored while it was fetching.
- **The wallet deny list (`DENY_LIST_URL`).** The archipelago connector and the
  gatekeeper of one process share one cached list. Each process still fetches it
  at most once per five minutes while it has admissions to check.
- **LiveKit occupancy.** Unchanged, as stated above: each process makes one room
  list and up to 4096 participant lists per 30 seconds, at most three in flight.
  The node's load is that times the process count.
- **The media server probe behind `/about`.** Kept per process: it answers
  whether this process reaches the media server. One request per 10 seconds per
  process, only where the probe is configured.
- **The disposable email domain list.** Kept per process: one fetch of a static
  file per hour per process.

- **The content deny lists (`DENYLIST_URLS`).** One process fetches each URL under
  a lease, as it takes the lease and every 120 seconds, and stores the list in
  `content.denylist_remote`; every process loads the stored lists every 30
  seconds. Each URL gets one request per interval from the node. A process that
  does not hold the lease hides a newly listed id up to 30 seconds later. A
  process that starts before a URL has a stored list fetches it once for itself.
  The lists stay out of the operator's `content.denylist`, and a URL is stored as
  its SHA-256, because its query may carry a credential.
- **Shop's DAPPS document and the two Credits goal documents.** Kept per process,
  by decision: one fetch of each every 60 seconds per process. Sharing them would
  have Shop and Credits read a row another area owns, an ownership edge this
  saving does not justify. The flags service answers by the asking site, so
  Shop's and Social's `dapps` documents are not one row.

## Next work

Social's write limits spend shared buckets: key-package claims, the message blob
budget, direct messages and community federation calls (`DATABASE.md`, "Shared
rate limit buckets", lists the scopes). So do Shop's trade posts, studio grants,
federation calls, tip forwards and Wert signing requests, Explore's place reports
and poster uploads, and the
gatekeeper's player report evidence budgets per client address. Explore's two
were fixed windows; as shared buckets they refill continuously, so a key that
spent its hour's budget gets one action back every hour divided by the budget
instead of the whole budget when the window closes.

Content deployments per pointer use the same table through a second operation,
`fleet_limit::hold`. A deployment reserves every pointer of its entity at once
(a scene has one per parcel) and gives them back when nothing was stored, so
the hold takes all of its keys in one statement or none, and a release deletes
only the rows the hold still owns. The process's own windows stay in front: they
refuse a pointer the process already holds without a statement, and they decide
alone when the store fails, misses its 250 ms deadline, or the entity names
more than 1,000 pointers (one statement costs about 17 µs a pointer). A pointer
another process holds is recorded in memory for the time it has left. The cap
on distinct pointers inside a type's window (`max_size`) stays per process: it
sheds that process's load, and a count over the shared rows would cost a scan
on every deployment.

The process count setting divides the limits listed above. A budget for subgraph
reads follows as a separate change: no limit on them exists to divide, and a new one needs a measured request
rate.
reads: no limit on them exists to divide, and a new one needs a measured request
rate.
