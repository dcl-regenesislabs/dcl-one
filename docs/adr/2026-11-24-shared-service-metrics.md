# Shared service metrics

- Status: Accepted
- Date: 2026-11-24

## Context

Before this change, Catalyst domain crates recorded into the Rust metrics facade. Serve, Pulse and the message router configured exposition independently. The standalone index worker enabled its listener and lag monitor only when INDEX_METRICS_BIND was set. HTTP instrumentation covered selected services, and WebSocket implementations measured different stages of delivery.

## Decision

Use a shared Rust library, dcl-metrics, for process recorder setup, HTTP observations, WebSocket observations and service metric declarations. Each executable initializes its recorder before starting workers. Each replica serves Prometheus exposition at exactly one address, `GET /metrics` on its operator listener. Service crates own domain metrics and record into their host process. Preserve domain metric names, units and histogram buckets. The HTTP migration below lists the changes for existing consumers. Use the shared HTTP families for request measurements across components.

Count an HTTP request once, through response headers, including an upgrade handshake. Track established WebSocket connections through closure or cancellation. Count messages at an identified transport boundary and distinguish send failures from successful writes. Use bounded labels and matched route templates. Process counters accumulate for the lifetime of the process.

## Consequences

Prometheus discovers individual processes. Domain libraries need no additional listeners. Instance identity belongs to target discovery. Each index process starts its listener and lag monitor by default. Allocate a distinct loopback socket for each index process sharing a network namespace. A bind conflict prevents index startup. The monitor checks chain heads once per minute and shares a probe across projections using the same RPC endpoint in that process. Compare parsed scrape output and exercise success, failure and cancellation paths when changing instrumentation.

## Scrape targets

A scrape reports observations made by one running process. For example, a Builder request and an ordinary Social WebSocket handled by the same serve replica appear together on that replica's port 5006. An index job handled by another process appears on that process's port 5008. Scaling serve to three replicas gives Prometheus three serve targets.

| Role | Address setting | Default target |
| --- | --- | --- |
| `catalyst serve` | `SERVE_METRICS_BIND` | `127.0.0.1:5006/metrics` |
| `catalyst pulse` | `PULSE_METRICS_BIND` | `127.0.0.1:5005/metrics` |
| `catalyst-message-router` | `MESSAGE_ROUTER_METRICS_BIND` | `127.0.0.1:5007/metrics` |
| `catalyst index` | `INDEX_METRICS_BIND` | `127.0.0.1:5008/metrics` |
| `catalyst profile-images` | `PROFILE_IMAGES_METRICS_BIND` | `127.0.0.1:5009/metrics` |

Serve and index enforce a loopback bind. Pulse, the message router and profile-images default to loopback and also accept other bind addresses. For those roles, restrict access to the configured socket at deployment. The message router also serves its health checks on that listener (`/health/live`, `/health/ready`), and profile-images its readiness on `/health`. Every listener made by `Registry::listen` answers `/health` with `OK`; one made by `Registry::listen_with` answers the `/health` the process gives it.

For a collector sharing the network namespace of one instance of each role, the following Prometheus configuration uses the default path `/metrics`. In a fleet, discover each replica and preserve its identity in the target labels. Local development stacks can assign different ports.

```yaml
scrape_configs:
  - job_name: catalyst-serve
    static_configs:
      - targets: ["127.0.0.1:5006"]
  - job_name: catalyst-pulse
    static_configs:
      - targets: ["127.0.0.1:5005"]
  - job_name: catalyst-message-router
    static_configs:
      - targets: ["127.0.0.1:5007"]
  - job_name: catalyst-index
    static_configs:
      - targets: ["127.0.0.1:5008"]
  - job_name: catalyst-profile-images
    static_configs:
      - targets: ["127.0.0.1:5009"]
```

## Collector and dashboard migration

Before deploying, inventory queries and alerts using the old Stats, connector or Camera Reel scrape jobs. Check deployment-managed Prometheus rules and Grafana dashboards as well as repository configuration. The index alerts in `infra/monitoring/index.rules.yml` retain their `catalyst-index` job and metric names.

Stage the private scrape targets in service discovery before the rollout. As each replica is upgraded, verify its target is up and a known HTTP request increments the new series. Switch its dashboards and alerts to the new job and remove its application scrape targets in the same rollout. The upgraded replica immediately stops serving `/social-rpc/metrics`, `/archipelago-ea-stats/metrics`, `/archipelago-ea-ws-connector/metrics`, `/camera-reel-service/metrics` and configured aliases.

For Stats, connector and Camera Reel, migrate request counts from `http_requests_total{handler,code,method}` to `dcl_http_requests_total{component,route,status_code,method}`. Select `component="stats"`, `"connector"` or `"camera-reel"`. Use `dcl_http_request_duration_seconds` for latency and `dcl_http_request_declared_size_bytes` for requests carrying a valid Content-Length. Review bucket-based latency alerts, especially Camera Reel's former 60-second bucket. The new histogram's largest finite bound is 30 seconds. Social's communities and RPC HTTP routes and Worlds continue to publish their existing HTTP families on the process scrape. Social's notifications, badges and events-notifier routes use the shared families, as listed below. For Social WebSocket admission alerts, `dcl_ws_admission_rejections_total{reason="authentication"}` counts invalid credentials. Query `reason="unavailable"` for verifier outages.

### Explore dashboards

Scrape the serve target at `SERVE_METRICS_BIND` (default `127.0.0.1:5006/metrics`). Move Places,
Events, Atlas and Registry HTTP request and latency queries to the shared `dcl_http_requests_total`
and `dcl_http_request_duration_seconds` families. Use the matched `route` template and
`status_code` in place of the legacy `handler` and `code` labels. Select
`component="explore"` for Places, Events, Atlas (`/api/…`) and Registry gateway routes
(`/asset-bundle-registry/…`). The Shop-owned Registry profile routes use `component="shop"`.
Review histogram thresholds when migrating latency alerts.

- Replace Atlas's map and minimap render-time queries with
  `dcl_map_render_duration_seconds{kind}`. Filter by `map`, `parcel`, `estate`, `minimap` or
  `estatemap`. The timer covers successful rendering and encoding on the blocking pool. The
  `dcl_map_render_errors_total{kind,reason}` counter distinguishes worker failures, render
  errors and waits that timed out. Use `dcl_map_image_cache_total{kind,result}` for hits, misses,
  shared renders and conditional responses. A PNG cache lookup that finds no image and
  times out waiting for a render counts as a miss. Use
  `dcl_map_render_duration_seconds_count` to count successful renders. To include renders
  that returned a server error, add `dcl_map_render_errors_total{reason="render_error"}`
  after aggregating both by `kind`.
- Use `dcl_registry_backend_requests_total{backend,outcome}` for Registry reads forwarded to a
  local native service or public upstream. The outcome distinguishes successful responses,
  upstream client and server errors, other HTTP responses, a full queue and request failures.
  An oversized backend body counts as a request failure. A cancelled forward before the
  backend body has been read produces no backend outcome. Use shared HTTP metrics for
  local answers, cancellations and route-level error rates.
  The Registry worker's own processing metrics belong on that worker's scrape.

### Notifications, badges and events-notifier

Serve runs the notifications API and its delivery jobs, the badge processor and the Segment
webhooks. The tables below map the series declared by the legacy services to the series on the
serve scrape. The legacy declarations are
[`notifications-workers` `inbox/src/metrics.ts` and `processor/src/metrics.ts`](https://github.com/decentraland/notifications-workers/tree/e2af2eec13a95fd71321822f35d140c6075d98d3)
at `e2af2eec`,
[`badges` `processor/src/metrics.ts`](https://github.com/decentraland/badges/blob/659e40a5006d83a3cce8bda46c47820f84c853ba/processor/src/metrics.ts)
with its catalogue declarations in `common/src/metrics.ts` at `659e40a5`, and
[`events-notifier` `src/metrics.ts`](https://github.com/decentraland/events-notifier/blob/1550a6e87e58000c92f35f93a75d78545db24edc/src/metrics.ts)
at `1550a6e8`. The events-notifier declarations are the same at `5ceb8abc`. The families the
three services took from shared packages are read at
[`core-components`](https://github.com/decentraland/core-components/tree/4c8e35b0cf7f68e525a76fd8f67c2f67ab626d1b/components)
`4c8e35b0` and `@well-known-components/logger` 3.1.3.

Families shared by all three services. The HTTP rows apply to the notifications, badges and
Segment webhook API routes. The processors' own status and probe paths are not carried.

| Legacy series | Type and labels | Status | Notes |
| --- | --- | --- | --- |
| `http_requests_total` | counter `method`, `handler`, `code` | renamed `dcl_http_requests_total{component="social",route,method,status_code}` | `route` is the matched template including the `/notifications`, `/badges` or `/events-notifier` prefix. `status_code` replaces `code`, and is `cancelled` for an interrupted handler. |
| `http_request_duration_seconds` | histogram `method`, `handler`, `code` | renamed `dcl_http_request_duration_seconds` | Same labels as the counter above. The largest finite bucket is 30 seconds. |
| `http_request_size_bytes` | histogram `method`, `handler`, `code` | replaced by `dcl_http_request_declared_size_bytes` | Observed only for requests with a valid Content-Length. |
| `dcl_db_query_duration_seconds` | histogram `query`, `status` | not carried | Queries run through `sqlx` directly, with no named-query wrapper to label them. |
| `wkc_logger_logs_total` | counter `logger`, `level` | not carried | On serve this family counts only Social RPC's own loggers. |

Badge processor:

| Legacy series | Type and labels | Status | Notes |
| --- | --- | --- | --- |
| `presence_events_total` | counter `event_sub_type`, `outcome` | renamed `badges_presence_events_total{outcome}` | No `event_sub_type` label. The `outcome` values are the node's own, including `scene_not_synced` and `failed`. Check them before reusing an alert. |
| `presence_grants_total` | counter | renamed `badges_presence_grants_total` | |
| `presence_sweeper_passes_total` | counter `result` | replaced by `dcl_job_runs_total{worker="badges-presence-sweep",outcome}` | `outcome` is `success`, `error` or `panic`. |
| `presence_sweeper_pass_duration_seconds` | histogram | replaced by `dcl_job_duration_seconds{worker="badges-presence-sweep"}` | Covers completed passes. Buckets are 0.01, 0.1, 1, 5, 30, 60, 300 and 1800 seconds. |
| `presence_sweeper_visits_total` | counter `outcome` | not carried | |
| `presence_sweeper_pruned_rows_total` | counter `table` | not carried | |
| `presence_sweeper_prune_backlog` | gauge `table` | not carried | |
| `presence_progress_interval_count` | histogram | not carried | |
| `presence_progress_serialized_bytes` | histogram | not carried | |
| `events_correctly_handled_count` | counter `event_type`, `event_sub_type` | not carried | The processor reads its sources in leased passes. Pass outcomes are in `dcl_job_runs_total{worker}`, with no count per event. |
| `handler_failures_count` | counter `event_type`, `event_sub_type`, `badge_name` | not carried | As above. |
| `processing_failures_count` | counter `event_type`, `event_sub_type` | not carried | As above. |
| `skipped_old_events_count` | counter `event_type`, `event_sub_type` | not carried | As above. |
| `events_processing_duration_seconds` | histogram | not carried | `dcl_job_duration_seconds{worker}` times whole passes, not single events. |
| `badges_granted_count` | counter | not carried | Only presence grants are counted, in `badges_presence_grants_total`. |
| `badge_grants_refused_total` | counter `badge_name` | not carried | |
| `attached_observers_count` | gauge `event_type`, `event_sub_type`, `badge_name` | not carried | |
| `available_badges` | gauge `badge_name`, `badge_category` | not carried | |
| `badge_catalog_load_total` | counter `result` | not carried | |
| `badge_catalog_invalid_row_total` | counter `reason` | not carried | |
| `webhook_badges_event_delay_in_seconds_total` | counter `event_type` | not carried | Segment events reach the processor through `social.client_events`. Use `badges_processor_cursor_lag{source="client_events"}` for its backlog. |
| `explorer_events_arriving_to_badges_count` | counter `event_type` | not carried | The webhook side is counted by `handled_explorer_events_count`. |
| `end_to_end_event_delay_in_seconds_total` | counter `event_type` | not carried | As for `webhook_badges_event_delay_in_seconds_total`. |

The processor also publishes series of its own. `badges_processor_cursor_lag{source}` gives
how far each source cursor is behind its head: in ids for `client_events` and `deployments`, and
in blocks for `sales:sale_event:matic`, `sales:trade_event:matic` and `sales:nft_event:matic`.
`badges_processor_cursor_gaps{source}` and `badges_processor_cursor_oldest_gap_seconds{source}`
count the open gaps of the `client_events` and `deployments` cursors and give the oldest one's age.
`badges_presence_waiting_events`, `badges_presence_queue_oldest_seconds` and
`badges_presence_queue_age_read_failures` describe the presence queue. Each leased job
(`badges-client-events`, `badges-deployments`, `badges-sales`, `badges-recount`,
`badges-presence` and `badges-presence-sweep`) reports `dcl_job_runs_total`,
`dcl_job_duration_seconds`, `dcl_job_in_progress` and `dcl_job_last_success_timestamp_seconds`
under its `worker` name.

Notifications: `notifications-workers` declared only the shared families above. The delivery
and retention jobs report the `dcl_job_*` families as `worker="notification-deliveries"` and
`worker="notification-broadcast-retention"`. The disposable email domain refresh is not leased.
It runs on every replica and reports them as `worker="notification-disposable-domains"`. The friend first-wear producer runs as
`worker="friend-first-wear"` and reports its cursor in the `badges_processor_cursor_*` gauges
under `source="friend_first_wear"`.

Events-notifier:

| Legacy series | Type and labels | Status | Notes |
| --- | --- | --- | --- |
| `handled_explorer_events_count` | counter `event_type` | same name | Counted when the event reports a time before Segment received it. |
| `handled_web_events_count` | counter `event_type` | same name | |
| `explorer_segment_event_delay_in_seconds_total` | counter `event_type` | renamed `explorer_segment_event_delay_in_seconds` (summary) | Query `explorer_segment_event_delay_in_seconds_sum` for the summed delay and `_count` for the observations. The summary also exposes quantiles. |
| `segment_webhook_event_delay_in_seconds_total` | counter `event_type` | renamed `segment_webhook_event_delay_in_seconds` (summary) | Query `_sum` and `_count` as above. The measured quantity changed. Legacy added the event's `sentAt` minus Segment's `receivedAt` (`src/controllers/handlers/forward-explorer-events.ts`, with `timestamp` set to `sentAt` in `src/logic/event-parser.ts:307`). The node observes the webhook's receipt time minus `receivedAt`, the actual Segment-to-webhook delay. Old and new values are not comparable, so do not reuse legacy thresholds. |
| `subgraph_ok_total`, `subgraph_errors_total`, `subgraph_query_duration_seconds` | `url`, and `kind` for errors | not carried | The notice producers read the node's chain indexes, not a subgraph. Serve emits these names for its other subgraph readers, with the `url` label redacted as the [Lambdas metrics](../../services/catalyst/docs/metrics/lambdas.md) describe. |

### Repointing scrapes

Remove the scrape targets of `notifications-workers` (inbox and processor), the badge processor
and events-notifier, and their `/metrics` paths. Scrape the serve target at `SERVE_METRICS_BIND`
(job `catalyst-serve`). `/metrics` is not public through the gateway. Then apply the renames above to the
dashboards and alerts that read these series.

Only the replica that holds a job's lease runs it, so badge processor, presence and notification
delivery series appear on that replica's target. After a hand-off, they continue on the new
holder's target. The webhook counters and HTTP families appear on whichever replica served the
request. Sum counters across serve targets, for example
`sum by (event_type) (rate(handled_explorer_events_count[5m]))`.

The exporter does not expire idle series. After a hand-off, the former holder keeps exporting
the last values of its gauges until it restarts: `badges_processor_cursor_*`, the presence queue
gauges and `dcl_job_last_success_timestamp_seconds`. Aggregate these across serve targets
instead of reading or alerting on them per target. For the last success, use
`max by (worker) (dcl_job_last_success_timestamp_seconds)`, so
`time() - max by (worker) (dcl_job_last_success_timestamp_seconds{worker="badges-client-events"})`
gives the age of the newest successful pass. A `max` or `min` of a cursor or queue gauge can
still return the former holder's stale value. Read those gauges from the target with the
newest `dcl_job_last_success_timestamp_seconds` for the job that sets them.

## Recording and querying

Declare a service counter, gauge or histogram in its owning crate and export its descriptor to the binary's registry. Supply fixed label keys and bounded values. For example, a Builder failure can identify a lookup layer. A collection ID belongs in a log. The registry validates conflicting declarations at startup and applies declared histogram buckets before observations begin.

The HTTP layer records completed requests at response headers and labels an interrupted handler `status_code="cancelled"`. The request-size histogram uses a valid Content-Length header. For request rate by component and route, use `sum by (component, route) (rate(dcl_http_requests_total{job="catalyst-serve"}[5m]))`.

Each serve replica samples the same NATS snapshot for `dcl_connector_peers` and `dcl_connector_islands`. For one deployment, use `max(dcl_connector_peers{job="catalyst-serve"})` to report the largest observed replica value. Use the same aggregation for islands. When querying several independent fleets, group by the discovery labels that identify each fleet.

The WebSocket wrapper counts application text and binary payloads on read and successful outbound flush. A successful flush measures progress at the local transport. Outbound message and byte counts begin when the sink receives a payload in `start_send`. An earlier readiness failure increments `dcl_ws_transport_errors_total{operation="ready"}`. Any previously buffered application payloads then count as failed. Application-level delivery acknowledgements and queue drops have their own semantics. Explore Auth exposes Socket.IO namespace sessions and handled inbound events at the boundary provided by its Socket.IO library. Sessions can also use polling.

Periodic workers report completed runs by outcome, duration, active passes and the last successful completion. A separate gauge counts leases held by the process. A process restart resets its local series. A worker that hands off to another process starts producing observations on the new owner's target.

## Locating a metric

| Measurements | Source under the repository root | Canonical target |
| --- | --- | --- |
| HTTP count, duration, declared size and in-flight requests | `library/dcl-metrics/src/http.rs`, ingress middleware installed by `mount_services` in `services/catalyst/comms/src/stats/http.rs`, component labels assigned in `services/catalyst/src/serve_routes.rs` and the service routers | Serve |
| WebSocket transport counts, bytes, errors, active connections and lifetime | `library/dcl-metrics/src/ws.rs`, wrapped around each upgraded socket | Serve |
| Operating-system measurements available on the host | `library/dcl-metrics/src/process.rs`, sampled when rendering the scrape | Each role |
| Builder collection resolution, Shop profiles, Explore accounts and Socket.IO | `services/catalyst/{builder,shop,explore}/src`; the serve registry lists each declaration group | Serve |
| Content synchronization (including `content_sync_oversized_pointer_changes_total` and `content_sync_manifest_rejections_total{reason}`), pruning and upload, storage spool and copy activity | `services/catalyst/{content,storage}/src` | Serve |
| Worlds deployments and uploads, Social RPC and other Social operations | `services/catalyst/worlds/src/core/metrics.rs`, `services/catalyst/social/src` | Serve |
| Gatekeeper, presence, Archipelago connector and its cached diagnostics | `services/catalyst/comms/src/{gatekeeper,presence,archipelago}` | Serve |
| Portal chain reads and supervised jobs | `services/catalyst/chain-index/src/portal`, `services/catalyst/jobs/src/instrumentation.rs` | The serve or index process executing the work |
| Index cursor lag, publication, mirror progress and freshness | `services/catalyst/src/index/metrics.rs` | Index |
| Profile image jobs and renderer runs | `services/catalyst/social/src/profile_images/worker.rs` | Profile-images |
| Pulse handshakes, simulation and clustering | `services/catalyst/comms/src/pulse/metrics.rs` | Pulse |
| Message delivery, latency, batch failures and connectivity | `services/catalyst/message-router/src/metrics.rs` | Message router |

The complete declaration groups for serve are composed in `services/catalyst/src/serve_lifecycle.rs`. A family with no observations may be absent until its first use. For the content sync worker, `time() - content_sync_last_heartbeat_timestamp_seconds` gives the age of its last successfully persisted heartbeat in seconds.
