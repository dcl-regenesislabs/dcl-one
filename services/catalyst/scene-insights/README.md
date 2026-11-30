# catalyst-scene-insights

The creator read API over the multiplayer scene telemetry store: what
`sdk-commands scene-insights` (`logs`, `tail`, `executions`, `metrics`) calls. Design and contract
choices: [scene insights server](../../../docs/adr/2026-11-29-scene-insights-server.md).

| Route | Operation | Answers |
| --- | --- | --- |
| `GET /v1/logs` | `logs-read` | `{sceneKey, logs, nextCursor, retentionStart}`; `from`, `to`, `level`, `source`, `q`, `execution`, `limit` (1-1000), `order` (`asc`, `desc`), `cursor` |
| `GET /v1/logs/tail` | `logs-read` | `text/event-stream`: `log` events (`id` resumes with `Last-Event-ID`), `error` events (`{error}`, the end), `retry:`, `: ping`; `lines` (0-1000) replays first |
| `GET /v1/executions` | `executions-read` | `{sceneKey, executions, retentionStart}`; `from`, `to` |
| `GET /v1/metrics` | `metrics-read` | `{sceneKey, from, to, metrics}`; `from`, `to` |
| `GET /v1/metrics/{metric}/series` | `metrics-read` | `{sceneKey, metric, type, unit, rateUnit?, stepSeconds, from, to, points}`; `from`, `to`, `step` (10-86400), `execution` |
| `GET /health/live`, `GET /health/ready` | none | On `SCENE_INSIGHTS_HEALTH_BIND` only: 200; ready answers 503 while the store does not answer the reader |

Every `/v1` request is a signed fetch whose `x-identity-metadata` names the scene: a World is
`{"sceneId": "<name>.dcl.eth", "realmName": "<name>.dcl.eth", "parcel"?: "x,y"}`, and a Genesis
City scene is `{"parcel": "x,y", "realmName": "main"}`. Errors are `{"error": "<reason>"}`.

## Configuration

| Variable | Default | Meaning |
| --- | --- | --- |
| `SCENE_INSIGHTS_BIND` | `0.0.0.0:5000` | The API listener; open it to the gateway alone |
| `SCENE_INSIGHTS_HEALTH_BIND` | `0.0.0.0:5001` | The `/health/*` listener, for the probes |
| `SCENE_INSIGHTS_CLICKHOUSE_URL` | required | The store's HTTP interface, e.g. `http://clickhouse.example:8123` |
| `SCENE_INSIGHTS_CLICKHOUSE_USER` | required | The store's read-only user |
| `SCENE_INSIGHTS_CLICKHOUSE_PASSWORD` or `_FILE` | required | Its password |
| `SCENE_INSIGHTS_CLICKHOUSE_DATABASE` | `scene_telemetry` | The telemetry database |
| `SCENE_INSIGHTS_CLICKHOUSE_MAX_CONCURRENT_QUERIES` | `5` | Queries per process at once; times the replica count, keep it under the reader's concurrency limit |
| `SCENE_INSIGHTS_QUERY_TIMEOUT_SECS` | `10` | One query's limit (sent as `max_execution_time`, so keep it within the reader's constraint) |

Each query also sends `max_result_bytes` (16 MiB): a log page over it is read again with fewer
rows. The reader's profile must let the client set `max_execution_time`, `max_result_bytes` and
`log_queries_min_type` (`readonly = 2`); tail polls and the readiness probe log only failures.
| `SCENE_INSIGHTS_METRICS_SERVICE_NAME` | unset | The `service.name` of scene metrics, when known: the metric tables sort by it first |
| `SCENE_INSIGHTS_SOURCE` | `dcl-one` | The scene source served (`dcl-one`, or `org` for decentraland.org scenes): the network the access checks read. Every query binds `SceneSource` to it next to `SceneKey`, since a scene key is unique only within its source |
| `SCENE_INSIGHTS_CATALYST_URL` | required | The node whose public routes the access check reads |
| `SCENE_INSIGHTS_CONTENT_URL` | `<catalyst>/content` | Its content server |
| `SCENE_INSIGHTS_WORLDS_URL` | `<catalyst>/worlds-content-server` | Its worlds content server |
| `SCENE_INSIGHTS_LAMBDAS_URL` | `<catalyst>/lambdas` | Its lambdas root (LAND rights) |
| `SCENE_INSIGHTS_ETH_RPC_URL` | unset | Ethereum JSON-RPC for contract-wallet signatures; unset, they are refused |
| `SCENE_INSIGHTS_TRUSTED_PROXY_CIDRS` | none | Proxies whose single `X-Real-IP` names the client: the gateway's network only |
| `SCENE_INSIGHTS_PERMISSION_CACHE_SECS` | `60` | The longest any access answer is cached (the scene, World permission and decision caches keep half each) |
| `SCENE_INSIGHTS_TAIL_RECHECK_SECS` | `300` | How often an open tail rechecks access |
| `SCENE_INSIGHTS_MAX_TAILS` | `200` | Open tails per process (4 per address, 16 per client source) |
| `SCENE_INSIGHTS_REQUESTS_PER_MINUTE` | `120` | Per client address and per wallet |

## Tests

`cargo test -p catalyst-scene-insights` runs the unit tests and `tests/contract.rs`. The contract
test serves the routes against a fake node and a fake store, with requests signed as the CLI
signs them. `tests/clickhouse.rs` runs every query against a real ClickHouse that has the
telemetry schema loaded, with the scene's key also stored under another source, which no query
may return. It skips unless `SCENE_INSIGHTS_TEST_CLICKHOUSE_URL` is set, with
`_USER`, `_PASSWORD` and `_DATABASE` for a user that may also insert.
