# The connector role under a lease

Status: Accepted

Date: 2026-12-11

One `catalyst serve`, the primary, holds every Archipelago connector socket and runs the island subscriber that mints for them. Which process that is comes from configuration (`FLEET_JOBS_ENABLED=true`), and the operator keeps it to one: "stop the primary before its successor starts". Nothing in the running system says which process holds the role, so no second process can take it over, and a primary that lost its database session keeps serving sockets as before.

This decision makes the role something a process holds, as a first step towards a successor that takes it automatically. It does not add a second candidate.

## Decision

With `CONNECTOR_ROLE_LEASED=true` the primary holds the role under the job lease `comms-connector-primary`, with the lease and fence mechanism of the fleet jobs.

- A term is a span in which the process holds the lease. While a term is open the process admits `/ws` and `/ws/v4` upgrades and runs the island subscriber.
- Between terms an upgrade is answered `503` with `Retry-After: 5`, the answer a draining connector already gives.
- When the process loses the lease, or shuts down, the term ends: every socket closes with 1012, then the subscriber stops. The process stands by for the lease and opens the next term when it has it.
- A term opens only after the sockets of the previous one are gone, so a socket never outlives its term.
- `/health` does not depend on the role. Its `server` check fails only on shutdown.

The setting defaults to false. Off, the primary admits sockets from startup to shutdown, as before. `serve` refuses the setting without `FLEET_JOBS_ENABLED=true`, `JOB_LEASES_ENABLED=true` and `NATS_URL`.

## Consequences

With the setting on, a fault of the lease session disconnects every player's signalling socket: a PostgreSQL restart or failover, or a keepalive that takes longer than its bound. Clients redial; the process admits them once it has the lease again, up to `JOB_LEASE_POLL_MS` plus a quarter later. Players stay in their LiveKit rooms meanwhile and receive no island change. Off, the same fault does not touch the sockets. That cost buys nothing while there is one candidate, which is why the setting is off by default: it exists so the mechanism can be exercised before a second candidate depends on it.

The lease session is one per process. A primary that loses it loses the role together with every fleet job lease it held.

## Not decided here

- A second candidate. The rule that one process is configured as primary, and is stopped before its successor starts, still holds. Before it can change: the gateway must route the connector paths to the holder, a holder must check the role's fence before it registers a socket, and the Cast presenter, whose sessions and bots live in the primary's memory, must end them with the term.
- The per-wallet realm rows of a deployment audience. A new holder can only borrow a fresh row, so a changed island waits for the row to lapse.
- A shorter poll for this lease than for the fleet jobs.
