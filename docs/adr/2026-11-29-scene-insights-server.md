# ADR: Scene insights server

Status: Proposed

## Context

Multiplayer scene pods ([Multiplayer runs one pod per scene](2026-11-28-multiplayer-pod-per-scene.md))
export logs and metrics to a telemetry collector, which writes them to a ClickHouse store under
the scene key the multiplayer controller writes on each pod
(`multiplayer.decentraland.org/scene-key`). Creators read that data with
`sdk-commands scene-insights` (`logs`, `tail`, `executions`, `metrics`). The public docs page
`docs/creator/sdk7/debugging/scene-insights` sets the permission rules, the 7-day retention, the
60 s permission cache, the 5-minute tail recheck and the 12-hour session.

The first contract was the CLI's own (`/v1/logs`, `/v1/logs/tail`, the scene in the signed
metadata). The CLI is not released on a stable tag and changes at the switchover anyway, so the
API is shaped as resources under the scene instead, and the CLI follows (see "CLI follow-up").

## Decision

`catalyst-scene-insights` (`services/catalyst/scene-insights`) is its own binary, image and
horizontally scaled deployment. The Catalyst node never links it. It holds the store's reader password and
no database or LiveKit credentials.

- **Routes.** All are `GET` under `/v1/realms/{realm}/scenes/{parcel}`:
  - `.../logs`: a JSON page (`Accept: application/json`, the default) or the live tail
    (`Accept: text/event-stream`). Both take the same filters (`level`, `source`, `q`,
    `execution`); a page also takes `from`, `to`, `order`, `cursor` and `limit` (1-1000), and the
    tail takes `limit` (0-1000) as the number of lines replayed first.
  - `.../executions`, `.../metrics` and `.../metrics/{metric}/series`.

  `realm` is `main` for Genesis City or a World name; `parcel` is any parcel of the scene, raw
  `x,y`. Probes are `/health/live` and `/health/ready`, on a listener of their own, so the API
  port is open to the gateway alone; ready also needs the node's content `/status`. The gateway
  routes `/multiplayer-scenes-insights-service/` (and that host) to it with the prefix stripped.
- **Errors and caching.** Every error, unknown routes and methods included, is `{"error": reason}`:
  400, 401, 403, 404, 405, 422 for a result too large to read, 429 for the caller's own limits and
  503 for the server's (both with `Retry-After`), and 504 for a query out of time. Every answer is
  `Cache-Control: private, no-store`.
- **Authentication.** Signed fetch goes through `dcl_auth::request` and accepts only the
  `insights` scoped login, when it grants the route's operation (`logs-read`, `executions-read`
  or `metrics-read`) and lasts at most 12 hours (5 minutes more for a client clock running
  ahead). A full login answers 401, so a session never outlives the 12 hours the docs promise.
  The signature covers the path, so the scene is bound to it; the identity metadata may be `{}`.
  Behind the gateway the server checks the route-local path (what the CLI signs) and the
  prefixed path from `x-original-path` (what a signed fetch over the full URL signs). The parcel
  must be signed raw: the gateway forwards a normalized path, so `%2C` matches neither. Contract
  wallets are checked over `SCENE_INSIGHTS_ETH_RPC_URL`, behind the node's per-source budget.
- **Scene.** The path resolves to the deployed entity holding that parcel, and the scene key is
  built from that entity's base parcel, as the multiplayer controller builds it:
  `world:<lowercase world>:<base>` or `genesis:<base>`.
- **Permission and reach.** Access is granted by any of:
  - the World's current owner, or the owner of the Genesis City base parcel: they read every row
    under the scene key, within retention;
  - the entity's `logsPermissions`, a World deployment collaborator whose grant covers the whole
    World or every parcel of the scene, or the operator, update operator, update manager or
    approved-for-all of the base parcel: they read only the rows of the currently deployed
    entity (`EntityId`), so a scene deployed later at the same base never exposes an earlier
    deployer's logs to them.

  The remaining case is accepted: a new owner (LAND bought, World name transferred) reads up to
  7 days of the previous owner's logs under the same key, as the owner of the place.

  The binary has no database access, so it reads these from the node's own public routes:
  content `POST /entities/active`; worlds `POST /world/{name}/scenes`,
  `/world/{name}/permissions` and `/world/{name}/permissions/deployment/address/{address}/parcels`;
  LAND `/lambdas/users/{address}/parcels/{x}/{y}/permissions`. A 404 or 400 is "nothing there"
  only when it carries the route's JSON error envelope; a bare 404 (a missing route) is a node
  failure. Scenes, World permissions and decisions are each cached for half the 60 s window, so
  no answer is older than 60 s. An unreachable node answers 503 and is never cached as a refusal.
- **Store.** Queries go to ClickHouse over HTTP. Every one is fixed SQL with query parameters,
  binds `SceneKey` (and `EntityId` for a deployment-only grant), and is bounded by a time range
  inside the retention. Pages are capped at 1000 rows and series at 1500 buckets, and each result
  at 16 MiB; a log page over it is read again with fewer rows. Executions and metric names are
  capped at 1000 with a `truncated` flag. Each process caps the queries it runs at once and keeps
  `SCENE_INSIGHTS_CLICKHOUSE_TAIL_QUERIES` of them for tail polls, so open tails never starve
  pages. A wallet runs at most 2 requests at once, and `q` needs 3 characters, below which the
  store's trigram index cannot narrow the scan.
- **Tail.** The tail polls the store in insertion order: `(InsertedAt, Timestamp, Seq, EventId)`.
  The schema adds `InsertedAt` for this, so a batch that arrives late is still delivered. Rows
  newer than a 2 s commit lag wait for the next poll. Event ids are positions derived from stored
  columns, so any replica resumes any stream, at most an hour back. Cursors carry a position only,
  never a scene. Open tails are capped per process, per address and per client source. The
  replay is released once sent.

## Gaps in the contract and the choices made

- **A World with several scenes** needs no special case: the path always names a parcel. The
  CLI resolves a single-scene World's parcel from `scene.json`.
- **The search order** is the table's sort key, `(Timestamp, Seq, EventId)`. `nextCursor` is set
  only when more rows match.
- **Replayed tail lines** carry the stream's start position as their event id. A reconnect after
  the replay resumes where the live part began, with no gap and no repeats.
- **A tail ends** in one of two ways:
  - With an `error` event: when a recheck refuses access, or when rechecks keep failing for
    5 minutes.
  - Without one, so the client reconnects, resumes and is checked again: when the scoped login
    expires, after 30 minutes, when the scene now resolves to another key, entity or reach, after
    repeated store failures, or when the process stops (SIGTERM).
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

## CLI follow-up

`sdk-commands scene-insights` (js-sdk-toolchain, `auth-server` branch) is not changed with this
server. To use it:

- Build every path under `/v1/realms/{realm}/scenes/{parcel}`: `realm` is `main` or the World
  name, `parcel` the `--position` or, without one, the scene's base parcel from `scene.json`
  (also for a World). Write the parcel raw (`x,y`), never `encodeURIComponent`.
- `logs` calls `.../logs`; `tail` calls the same `.../logs` with `Accept: text/event-stream`
  (already sent) and `limit` instead of `lines`, and may send `--level`/`--query` as `level`/`q`
  instead of filtering locally; `executions` and `metrics` call `.../executions`, `.../metrics`
  and `.../metrics/{metric}/series`.
- Sign `{}` as metadata; the scene no longer goes in it.
- Map 422 like 504 ("narrow the range or the filters"); 503 from a busy store is already retried.
- Read `truncated` on executions and metric names and say when the list was cut.
- Refuse `--query` shorter than 3 characters before sending.
- Drop the reference to the old service's `docs/openapi.yaml`; the crate README is the contract.
- Check `DEFAULT_SERVER` resolves to this gateway at the switchover; `TRUSTED_TARGET_DOMAINS`
  leaves dcl.dev out, so testing there needs `--trust-target`.

## Consequences

- One more image and deployment (`scene-insights-images.yml`, `QUAY_SCENE_INSIGHTS_REPOSITORY`).
- Every access check costs up to three requests to the node within the cache window.
- A future move to direct SQL on the worlds and land-authz tables needs database credentials in
  this deployment.
- Revocation reaches an open tail within the recheck interval plus the cache window: about
  6 minutes by default.
