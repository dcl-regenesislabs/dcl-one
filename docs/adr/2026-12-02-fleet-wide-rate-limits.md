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
   processes share the budget exactly. A refused spend writes nothing. The database
   clock supplies the time.

A caller may refund a spend whose work did not land; the refund returns only the
part that has not refilled.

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

- An admitted request on a limited route costs one upsert on a hot row. The rows
  are write-ahead logged; an unlogged table would remove that cost and empty the
  buckets on a crash or failover. Measure the write cost on the busiest limited
  route before changing it.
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
  pin a client to a process.
- The Cast presenter keeps its sessions in one process's memory. Its route runs
  on the primary, as the archipelago socket does, so its presentation cap and its
  one presentation per room hold for the node.
- The Social socket cap per address and its subscription bucket stay per process
  until processes announce socket claims to each other. A divided socket cap would
  refuse a person's own devices, and a divided subscription burst would refuse a
  reconnecting client's streams.
- Every `serve` keeps its own complete LiveKit occupancy reads at their cadence,
  because presence corrects missed room events from them
  ([World presence](2026-11-21-world-presence-counts-as-online.md)). The load on
  LiveKit is the per-process budget times the process count.

## Next work

The in-process limits move to shared buckets by area: Social writes, Shop writes,
Explore and gatekeeper reports, and content deployments per pointer. The process
count setting, the Cast route and the socket claims follow as separate changes.
