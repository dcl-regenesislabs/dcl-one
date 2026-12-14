# Readiness for a Catalyst API replica

## Decision

Use `GET /health` on each `catalyst serve` replica to decide whether to send it traffic. HTTP 200 and a top-level `status` of `pass` mean all required checks passed. A required check that fails or times out produces HTTP 503 and `fail`. Each entry in `details` reports its own `status` and a boolean `required`. A 200 response can contain failed diagnostics.

Each service owns its readiness predicate. Serve runs the applicable checks concurrently in process, with a two-second deadline per check. Concurrent probes share one evaluation and reuse the result for one second. Responses carry `Cache-Control: no-store`.

| Required check | When the replica can accept traffic |
| --- | --- |
| `server` | Its listener has started and is accepting requests. |
| `social-rpc` | Its initial fanout subscription is ready to admit connections, or this process runs in explicit brokerless standalone mode. |
| `map` | Its first grid is loaded. This check applies to replicas configured with the sources for a mainnet map. |

Serve requires `NATS_URL` at startup so that replicas cannot silently start independent Social socket populations. Set `SERVE_STANDALONE=true` (or pass `--serve-standalone`) only for a deployment with one Serve process. This permits brokerless local delivery. A configured broker still requires the initial subscription. A deployment with `ARCHIPELAGO_CONTROL_V4_AUDIENCE` always requires a broker for island assignments. Once the first subscription is ready, a later broker outage leaves socket admission open.

## Shared dependencies

Moving a request to another replica helps when the failure is local. The following signals are visible to operators and excluded from the HTTP routing decision.

| Diagnostic | Meaning of a failed check |
| --- | --- |
| `content` | Sync reports bootstrap or failure. Followers mirror the leader's published state and can all report bootstrap during lease takeover. The same routing policy applies on both sides of the handoff. Nodes explicitly serving unsynced content omit this check. |
| `comms` | The configured Pulse heartbeat appears unhealthy. A Pulse outage or clock skew can affect this observation across replicas. |
| `postgres` | A query through the request pool failed or exceeded the deadline. This can indicate local pool saturation or a shared database outage. Withdrawing a busy replica would move its load onto peers. |
| `storage` | The blob store's content or item-files tree could not be listed within the deadline: the volume is not mounted in this process, or it stopped answering. The replicas of a node share the volume, so its loss would fail all of them. While one probe has not returned, the check fails without starting another. |
| `nats` | The link to the broker is down, as during a disconnect or reconnect. A process started with `SERVE_STANDALONE=true` and no broker omits this check. |

A failed `storage` check on one replica while its peers pass points at that replica's mount; the routing decision still ignores it, so alert on it per replica. Alert on these diagnostics separately. During a database outage, database-backed requests can fail while the API stays in rotation and other routes continue serving.

## One health endpoint per process

Each process answers one health endpoint. A service hosted by `catalyst serve` registers its readiness as a check of the root `/health` (`services/catalyst/src/serve_health.rs`) and mounts no probe path of its own; a process of its own, such as `catalyst profile-images`, answers one `/health` on its own listener. The probes of the replaced services that the node does not serve are recorded as not carried in their parity records: the social API's `/health/live`, `/health/ready` and `/health/startup` (its readiness is the `social-rpc` check), the notifications service's `/health/*` and the badge processor's `/status`.

A service adds a check only for readiness of its own beyond the shared dependencies above. Notifications and badges have none: their HTTP routes read the database, which `postgres` reports, and need no startup work to finish first. Their processors are leased jobs that run on one replica at a time, so a check that each replica holds the lease would withdraw every other replica; the jobs' state is on `/admin/api/jobs`.

## Deployment

Configure load balancers to probe `/health` directly on each backend and withdraw individual replicas on 503. Set the HTTP probe timeout above the two-second check deadline (for example, five seconds) so the API can return a result even when a diagnostic times out. The apex gateway samples one backend per request. If every target fails a required check, the load balancer's all-targets-unhealthy policy determines whether to fail open or return an unavailable response. Choose and verify that policy at deployment. Use a process or listener liveness probe for restart decisions. Nginx has its own `/_gateway/healthz`. The service probes serve still mounts keep their published response formats.

The development supervisor starts Pulse once `/status` confirms the API is listening. Offline and testnet stacks then require both HTTP 200 and passing PostgreSQL and comms diagnostics from `/health` before reporting the stack ready for players. The local mirror uses `/about` during startup so it can launch while its historical map indexes catch up. Sites and separately deployed workers have their own lifecycle checks.
