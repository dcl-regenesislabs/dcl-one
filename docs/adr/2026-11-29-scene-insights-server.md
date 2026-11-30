# ADR: Scene insights server

Status: Proposed

## Context

Multiplayer scene pods export logs and metrics to a telemetry collector, which writes them to a
ClickHouse store under the scene source and scene key the hosting controller writes on each pod
(`hosting.decentraland.org/source` and `hosting.decentraland.org/scene-key`). The source is the
network the scene runs for: `dcl-one`, or `org` for a decentraland.org scene. A scene key is
unique only within its source: a decentraland.org World and a dcl-one World of the same name have
the same key. Creators read that data with
`sdk-commands scene-insights` (`logs`, `tail`, `executions`, `metrics`). The CLI client is the API
contract: its routes, signed requests, response fields and error statuses. The public docs page
`docs/creator/sdk7/debugging/scene-insights` sets the permission rules, the 7-day retention, the
60 s permission cache, the 5-minute tail recheck and the 12-hour session.

## Decision

`catalyst-scene-insights` (`services/catalyst/scene-insights`) is its own binary, image and
horizontally scaled deployment. `serve` never links it. It holds the store's reader password and
no database or LiveKit credentials.

- **Routes.** All are `GET`: `/v1/logs`, `/v1/logs/tail` (server-sent events), `/v1/executions`,
  `/v1/metrics` and `/v1/metrics/{metric}/series`. Probes are `/health/live` and `/health/ready`,
  on a listener of their own, so the API port is open to the gateway alone. The gateway routes
  `/multiplayer-scenes-insights-service/` (and that host) to it with the prefix stripped, so the
  API checks each signature over the `/v1/...` path the CLI signs.
  Every error is `{"error": reason}` with the status the CLI maps: 400, 401, 403, 404, 429 or 503
  (both with `Retry-After`), or 504 for a query that ran out of time or memory.
- **Authentication.** Signed fetch goes through `dcl_auth::request`. It accepts the `insights`
  scoped login when the login grants the route's operation (`logs-read`, `executions-read` or
  `metrics-read`) and lasts at most 12 hours (5 minutes more for a client clock running ahead). A full login is accepted too. Contract wallets are
  checked over `SCENE_INSIGHTS_ETH_RPC_URL`, behind the node's per-source budget.
- **Scene.** The scene comes only from the signed `x-identity-metadata`. A World is
  `{sceneId, realmName, parcel?}`, and a Genesis City scene is `{parcel, realmName: "main"}`. It
  resolves to the deployed entity, and the scene key is built from that entity's base parcel, as
  the controller builds it: `world:<lowercase world>:<base>` or `genesis:<base>`.
- **Permission.** Access is granted by any of these:
  - the entity's `logsPermissions`;
  - for a World, the current owner, or a deployment collaborator whose grant covers the whole
    World or every parcel of the scene;
  - for Genesis City, any of the five LAND rights on the base parcel.

  The binary has no database access, so it reads these from the node's own public routes:
  - content `POST /entities/active`;
  - worlds `/world/{name}/scenes`, `/world/{name}/permissions` and
    `/world/{name}/permissions/deployment/address/{address}/parcels` (served by
    `worlds::core::permissions` and `worlds::policy`);
  - LAND `/lambdas/users/{address}/parcels/{x}/{y}/permissions` (the land-authz index).

  Scenes, World permissions and decisions are each cached for half the 60 s window, so no
  answer is older than 60 s. An unreachable node answers
  503 and is never cached as a refusal.
- **Source.** A deployment serves one source, `SCENE_INSIGHTS_SOURCE` (default `dcl-one`): the
  network whose node its access checks read. It reads no other source's rows.
- **Store.** Queries go to ClickHouse over HTTP. Every one is fixed SQL with query parameters,
  binds `SceneSource` to the deployment's source and `SceneKey` to the authorized key (the
  leading sort key columns), and is bounded by a time range inside the retention.
  Pages are capped at 1000 rows and series at 1500 buckets, and each result at 16 MiB; a log page
  over it is read again with fewer rows. Each process caps how many queries it runs at once.
- **Tail.** The tail polls the store in insertion order: `(InsertedAt, Timestamp, Seq, EventId)`.
  The schema adds `InsertedAt` for this, so a batch that arrives late is still delivered. Rows
  newer than a 2 s commit lag wait for the next poll. Event ids are positions derived from stored
  columns, so any replica resumes any stream, at most an hour back. Cursors carry a position only,
  never a source or a scene: every query, tail polls and cursor pages included, binds both from
  the deployment and the authorized metadata. Open tails are capped per process, per address and per client source.

## Gaps in the contract and the choices made

- **A World with several scenes and no parcel** answers 400 and asks for `--position`.
- **The search order** is the table's sort key, `(Timestamp, Seq, EventId)`. `order=asc|desc`
  is read from the query, as the CLI sends it. `nextCursor` is set only when more rows match.
- **Replayed tail lines** carry the stream's start position as their event id. A reconnect after
  the replay resumes where the live part began, with no gap and no repeats. The client never
  depends on this.
- **A tail ends** in one of two ways:
  - With an `error` event: when a recheck refuses access, or when rechecks keep failing for
    5 minutes.
  - Without one, so the client reconnects, resumes and is checked again: when the scoped login
    expires, after 30 minutes, when the scene now resolves to another key, or after repeated
    store failures.
- **Levels** come from OpenTelemetry severity numbers: 1-8 debug, 9-12 info, 13-16 warn and 17 or
  more error. The severity text is used when the number is unset. Sources other than `scene`,
  `engine` and `stderr` read as `unknown`. A missing event id reads as `""`.
- **Sums** are read as delta points: a bucket's `sum` is the total of its points, and `rate` is
  that total divided by the step. `metrics` lists only `dcl.scene.<group>.<field>` names.
- **`instanceId`** is the stored `service.instance.id` (the scene pod's name), returned unchanged.
- **Ranges.** `to` is capped at now. A range longer than 7 days is refused, and `from` is clamped
  to the retention start. When omitted, the defaults are 1 hour for logs and series and 24 hours
  for metric names and executions. The default step gives about 300 buckets, with a minimum of
  10 s.
- **Store failures.** A query out of time or memory answers 504. Too many concurrent queries
  answers 429 `Retry-After: 1`. Any other failure answers 503 `Retry-After: 5`.

## Consequences

- One more image and deployment (`scene-insights-images.yml`, `QUAY_SCENE_INSIGHTS_REPOSITORY`).
- Every access check costs up to three requests to the node within the cache window.
- A future move to direct SQL on the worlds and land-authz tables needs database credentials in
  this deployment.
- Revocation reaches an open tail within the recheck interval plus the cache window: about
  6 minutes by default.
