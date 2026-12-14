# Gateway

Nginx public entry for APIs and Sites (routing source).

On the apex, a top-level browser navigation to an unclaimed page receives the Sites illustration at `/errors/404.html` with HTTP 404. The gateway offers this representation to Catalyst on its catch-all only (`GET` or `HEAD`, `Sec-Fetch-Mode: navigate`, `Sec-Fetch-Dest: document`). Catalyst selects it from the unmatched-route handler. A registered API resource keeps its response, including its own 404. Service hosts, API namespaces, file requests and fetches keep their original representations. The gateway reserves the configured node routes and literal aliases automatically. Add any other bare Catalyst namespace to `APEX_API_ROOTS`. The integrated API image carries the self-contained document from the same Sites build. Catalyst serves the bytes directly on an eligible route miss. Updating either image first, restoring an earlier version, or running a standalone node without the file preserves a native 404.

The exact `/places/place?position=...` and `/places/world?name=...` endpoints, including their trailing-slash forms, stay backend social cards; `/places/place/<position>`, `/places/world/<name>` and their `.data` requests go to Sites, and the JSON catalogue stays under `/places/api`.

The exact `/events/assets/event-default.webp` path serves Catalyst's bundled event image. Event uploads and mirrored posters use the node's `PUBLIC_URL` plus the `/events-assets-099ac00` mount. The bundled image uses the `/events` mount; `EVENTS_BASE_URL` remains the legacy website origin used by sitemaps, world-event default posters and Slack links. Notification page links use the independent `EVENTS_SITE_URL` Sites origin (default `https://decentraland.org`).

## Event poster conversion

A native player requests an event poster through `/metamorph-api/convert` without a width. For the configured node's poster mounts, its bundled default and the canonical event bucket, JPEG and PNG sources retain their original bytes on the first and repeat requests. WebP and GIF sources produce a still image with a longest side of up to 960 pixels. Opaque stills use JPEG. Stills with transparency use PNG and are resized once more to fit within 640 × 640 pixels if the first PNG exceeds 2 MiB. Other image formats, including AVIF, return HTTP 415 on this native route.

The browser converter `/media/convert` accepts an explicit width of 80, 160, 320, 640 or 960. Direct asset requests return the original artwork.

Set `node_base` to the public node URL, including any deployment prefix. These examples inspect the response headers for the same bundled poster.

```sh
node_base=https://node.example.org
poster="$node_base/events/assets/event-default.webp"

# Native player's final raster
curl --head --get --data-urlencode "url=$poster" "$node_base/metamorph-api/convert"

# Browser's 640-pixel thumbnail
curl --head --get --data-urlencode "url=$poster" --data-urlencode 'width=640' "$node_base/media/convert"
```

The node's remote-source policy applies to both requests. A restricted node may return 403. A saturated thumbnail queue returns 503 with `Retry-After: 1`. Successes advertise a one-day public cache lifetime. When checking a change of representation, compare a previously requested native URL with a fresh one. A CDN or player can serve a cached copy until its one-day freshness lifetime expires. If an immediate refresh is required, invalidate the affected native conversion URLs at the edge and check the player cache separately. [Event poster decision](../../docs/adr/2026-11-24-event-poster-raster-delivery.md)

## Gateway operations

Referral quotas, the `POST /entities` burst limit and daily quota, the
`/auth-api` pending sign-in caps, the `/contents` rate limit and the budget of
contract-wallet signature checks use the backend TCP peer by default. Configure
`HTTP_TRUSTED_PROXY_CIDRS` on the API process with the direct backend proxy
networks (the gateway's container network), and ensure those proxies overwrite
a single valid `X-Real-IP`. An
empty setting trusts no forwarded header (only a loopback peer may name the
client to the other per-client limits and IP bindings) and therefore buckets
traffic behind a non-loopback gateway under that gateway's peer address: every
deployer then shares one deploy limit. For an untrusted private or loopback
peer, the contract-wallet budget counts nothing, and `/auth-api` skips its
per-network cap and keeps only its global cap. The API also reads
`x-original-path` only from a trusted peer, so behind an unlisted gateway every
signed request on a path the gateway rewrote is refused with 401. The API logs
one warning when an untrusted private peer forwards `X-Real-IP`, one when it
forwards `x-original-path`, and `/auth-api` one the first time it sees an
untrusted private or loopback peer. Missing or malformed X-Real-IP from a trusted peer
fails closed. This API-side setting is separate from
`GATEWAY_TRUSTED_PROXY_CIDRS`, which controls the gateway's upstream CDN trust.
Verify the deployed trust chain and client bucket separation before cutover:
without it every client behind the gateway shares one `/contents` budget
(1000 requests a minute by default) and gets 429s past it.

Place reports count against the reporter's wallet and, when its address names
one client (a trusted proxy's `X-Real-IP` or a public peer), its network. Behind
an unlisted private gateway only the wallet limit applies, and fresh wallets cost
nothing, so set `HTTP_TRUSTED_PROXY_CIDRS` to keep the per-network report limit.

The transaction relay's per-client burst limit (`RATE_LIMIT_MAX_REQUESTS` per
`RATE_LIMIT_WINDOW_MS`, 30 a minute by default) applies the same rule: only a
public peer or a trusted proxy's public `X-Real-IP` names a client. Behind an
unlisted private gateway, without a peer address, or when the trusted proxy
forwards no public address, relay requests get no burst limit and only the per-wallet daily quota applies;
the API logs one warning naming `HTTP_TRUSTED_PROXY_CIDRS`.

Set `PUBLIC_URL` to the externally reachable node base URL, including its port and any deployment prefix. Without it, the node uses its bind address (for example `http://0.0.0.0:<port>`), which is only a local fallback and cannot provide public image or notification links. See [event client and deployment guidance](../../services/catalyst/docs/events.md).

```sh
nix build .#image-gateway --out-link .cache/gateway-image
docker load --input .cache/gateway-image
python3 infra/gateway/smoke.py --revision "$(git rev-parse HEAD)" --arch amd64   # or arm64
docker run --rm --network dcl-one --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:rw,nosuid,size=512m -p 8080:8080 -e GATEWAY_DOMAIN=example.org \
  quay.io/decentraland/dcl-one-gateway:main
```

| Setting | Default | Meaning |
| --- | --- | --- |
| `GATEWAY_DOMAIN` | `localhost` | Base domain |
| `GATEWAY_HOST_ALIASES` | empty | Extra apex hosts |
| `GATEWAY_APIS_UPSTREAMS` | `apis:5210` | API destinations. Requests are spread over them, except `/auth-api/socket.io` and `/social-rpc`, which reach one of them by client address |
| `GATEWAY_SITES_UPSTREAMS` | `sites:5212` | Sites destinations |
| `GATEWAY_PRIMARY_UPSTREAMS` | empty | The one API process that runs with `FLEET_JOBS_ENABLED=true`. It takes `/ws`, `/archipelago-ea-ws-connector/ws`, `/archipelago-ea-stats/ws` and `/cast-presenter-service`, whose state that process holds for the node. Empty, they take `GATEWAY_APIS_UPSTREAMS`: set it as soon as the node runs more than one API process |
| `GATEWAY_SCENE_INSIGHTS_UPSTREAMS` | empty | Scene insights API destinations (its port 5000); empty leaves `/multiplayer-scenes-insights-service/` and its host unrouted |
| `GATEWAY_ADMIN_CIDRS` | empty | Operator networks; empty denies all |
| `GATEWAY_TRUSTED_PROXY_CIDRS` | empty | Proxies trusted for client IP and scheme |
| `GATEWAY_READ_RATE` | `100` | Requests per second per client outside the content, storage, worlds and deploy zones |
| `GATEWAY_READ_BURST` | `300` | Burst allowed above `GATEWAY_READ_RATE` (a web explorer boot is ~150 requests in its first second) |
| `GATEWAY_TRUSTED_SYNC_PEER_IPS` | empty | Sync peers exempt from the `read` and `content` request limits; list the API's `TRUSTED_SYNC_PEER_IPS` |
| `GATEWAY_STORAGE_TRUSTED_CIDRS` | empty | Client networks (such as scene-host egress) with a higher, bounded storage budget |
| `GATEWAY_RESOLVERS` | resolv.conf | DNS servers |
| `GATEWAY_STORAGE_ROOT` | empty | Legacy root: serves its `contents` child after an API redirect |
| `GATEWAY_CONTENT_DIR` | `<GATEWAY_STORAGE_ROOT>/contents` when set | Content tree mounted read-only; API sets `STORAGE_X_ACCEL_BASE=/__protected_storage` |
| `GATEWAY_MODE` | empty | Empty renders the full gateway; `scene-storage` renders only [scene storage](#scene-storage-mode). Any other value fails at startup |

`GATEWAY_CONTENT_DIR` selects the content tree directly, for example
`/shared/content`. It takes precedence over `GATEWAY_STORAGE_ROOT`, whose
existing `<root>/contents` layout remains the default. Mount the content tree
read-only and keep `STORAGE_X_ACCEL_BASE=/__protected_storage` on the API.
The application authorizes delivery before redirecting to that internal
location; the gateway does not probe other trees. Do not mount private item
files or report evidence beneath the content tree.

- Publish only port 8080; keep APIs and Sites private; terminate TLS before it.
- Operator paths (`/admin`, `/server`, `/metabase`, telemetry admin, and an `admin` segment directly under an API mount or its `/v1` or `/api`, such as `/rpc/admin` or `/shop-api/v1/admin`, and the worlds `/worlds-content-server/gc` and `/reprocess-ab`) are gated on the normalized path; an allowed network does not authenticate.
- Never trust arbitrary client networks as proxies; a trusted proxy must set `X-Forwarded-For` and `X-Forwarded-Proto`.
- The gateway overwrites client IP, forwarding, `X-Catalyst-Admin-Gate` and `x-original-path` headers and removes `True-Client-IP`. The API reads `x-original-path` only from a loopback peer or one in `HTTP_TRUSTED_PROXY_CIDRS` and drops it from any other, so a signed request on a path the gateway rewrote is refused unless the gateway's network is listed there.
- CORS: the gateway adds `Access-Control-Allow-Origin: *` to an answer that carries none, except the builder's: under `/builder-api/` (the `builder-api.<domain>` host) and its routes the node also serves at the root (`/v1/collections`, `/v1/storage`, `/v1/thirdParties`, an address's `/v1/<address>/collections` and `/v1/<address>/items`, and the rest of the builder's `/v1` paths), the API's `CORS_ORIGIN` allow-list alone decides which origin may read the answer. `/v1/items` is among them only where no root alias claims it: the apex host's `^~ /v1/items` prefix alias sends the whole tree to `/marketplace-api`, so the builder's item reads and its file and video uploads are reached there under `/builder-api/`. An answer the gateway wrote itself, a 413, 429 or 503 that never reached the API, keeps the wildcard on the builder's paths too, so a browser reads the refusal instead of an opaque error.
- `/internal/pulse`, `/internal/message-router` and `/metrics` are not public; internal callers use the APIs' private address.
- Client affinity: `/auth-api/socket.io` and `/social-rpc` (the `rpc-social-service-ea` host included) reach one API process per client address, by a consistent hash over `GATEWAY_APIS_UPSTREAMS`. An Engine.IO session lives in one process, and so do the Social sockets' cap per account and subscription budget, which are then the client's as with one process. Two limits: every client behind one address (a carrier NAT, an office) shares a process, and a proxy in front of the gateway that is not in `GATEWAY_TRUSTED_PROXY_CIDRS` makes every client hash alike, so one process takes them all. A change of the replica set moves some clients to another process on their next connection.
- Limits: bodies 1 MiB (content deployments 2,096, worlds deployments 360, world settings 12, world storage 529,408 bytes (the service's largest body plus slack), builder collection saves 2, item files 21 and validator verdicts 5, builder item videos 251,048,576 bytes streamed unbuffered, report evidence 5; `/_scene` is the node's and keeps the 1 MiB default); 100 r/s per client with a burst of 300 (`GATEWAY_READ_RATE`, `GATEWAY_READ_BURST`; content 100, worlds writes and admin routes 30, Segment webhooks under `/events-notifier` 300 with a burst of 600, deployments 5 with a burst of 200 for content and 4 for worlds); 10 deployment or report evidence uploads in flight per client, then 429; `%3F` in paths returns 400, except in a `/world-storage` path forwarded unrewritten.
- Request bodies are buffered in `/tmp/gateway` before the APIs see them, except content deployments, which stream to the APIs, where they are spooled to the storage disk. With `--tmpfs /tmp` as above, that buffer is memory, and a body that does not fit fails with nginx's own 500. Size the tmpfs for the buffered uploads in flight (10 per client, worlds deployments up to 360 MiB each), or mount a disk volume at `/tmp`.
- World storage keys: a `storage.<domain>`, `world-storage.<domain>` or `gateway.<domain>/storage` request is forwarded from the path as the client sent it, under `/world-storage`, so `%2F` and `%3F` in a key reach the service; a path with dot or empty segments takes the normalized rewrite instead. The storage body cap answers the service's JSON 413.
- `/world-storage` (after host rewriting): reads 100 r/s per client (burst 400), writes also 30 r/s (burst 60). Each client address in `GATEWAY_STORAGE_TRUSTED_CIDRS` gets a separate 1000 r/s budget (burst 1000); the allowance is per address, not per CIDR, and never disables limiting. Startup rejects overlaps with `GATEWAY_TRUSTED_PROXY_CIDRS`.

A service subdomain `<sub>.<domain>` reaches the APIs under `/<sub>`, except
upstream host names served under another prefix: `abcdn` and `abgen-cdn` →
`/ab-cdn`, `asset-bundle-registry-abgen` → `/asset-bundle-registry`,
`rpc-social-service-ea` → `/social-rpc`, `market` → `/shop`, `storage` →
`/world-storage`, `comms-gatekeeper-local` → `/comms-gatekeeper`; `peer` and
`worlds` are the root. `gateway.<domain>/<sub>/...` uses the same table, and a
path already under the target prefix is not prefixed twice. On `credits`, the
paths credits-server itself serves under `/credits` (the bare `/credits`,
`/credits/packs`, `/credits/checkout`, `/credits/orders/...` and
`/credits/authorize...`) are prefixed too, since the node serves them under its
`/credits` mount. `/credits/iap/...` is prefixed the same way for parity,
though the node does not serve it yet.
Any other `/credits/...` path is taken as already prefixed: Stripe's
`/credits/webhook`, and the node's own `/credits/packs/{sku}/...`. A scene builds a service
URL from its realm base URL, so the realm hosts `worlds-content-server`,
`realm-provider` and `realm-provider-ea` leave a path under `/comms-gatekeeper/`
or `/cast-presenter-service/` unprefixed; no service of these hosts has such a path.

## Scene storage mode

With `GATEWAY_MODE=scene-storage` the image serves world storage to hosted scene
pods and nothing else. The storage service is then reached over plain HTTP
inside the cluster network. A deployment must let only scene pods reach port
8081, with network policies (the `dcl-one-infra` repository).

- Port 8081 answers any `Host`. It forwards `/values...`, `/players...` and
  `/env...` (the scene SDK's storage paths) to `GATEWAY_APIS_UPSTREAMS` under
  `/world-storage`, with the path and query as sent, so `%2F` and `%3F` in a key
  reach the service. `x-original-path` is the path as sent. Every other path,
  and a path with dot segments (`.`, `..`, `%2e`) or empty segments (`//`), gets 404.
- The client is the TCP peer. Rate and connection limits, `X-Real-IP`,
  `X-Forwarded-For` and `CF-Connecting-IP` use it; forwarded headers and
  `GATEWAY_TRUSTED_PROXY_CIDRS` are ignored. `True-Client-IP`, `Forwarded`,
  `X-Forwarded-Host` and `X-Catalyst-Admin-Gate` are removed.
- Limits per client address: 100 requests a second (burst 400), of which writes
  30 a second (burst 60), the public `/world-storage` budget; 16 connections with
  a request in progress and 4 writes in flight, then 429. The server takes 256
  requests in progress at once, then 429. Bodies are capped at 529,408 bytes, answered with
  the service's JSON 413.
- Timeouts: 10 s for request headers, the body and each write to the client,
  15 s keep-alive, 5 s to connect to the APIs and 30 s for their answer.
- Port 8080 serves only `/_gateway/healthz` (200) for liveness and readiness
  probes; any other path is 404. Port 8081 has no health path.
- Answers are streamed to the client and never written to disk. Only request
  bodies are buffered in `/tmp/gateway`: 256 bodies of up to 529,408 bytes,
  about 130 MiB. A 256 MiB `/tmp` leaves room for nginx's own files.
- The other settings keep their validation; `GATEWAY_SITES_UPSTREAMS` and the
  rest of the public routing are not used.

```sh
docker run --rm --network dcl-one --read-only --cap-drop ALL --security-opt no-new-privileges \
  --tmpfs /tmp:rw,nosuid,size=256m -p 8081:8081 -e GATEWAY_MODE=scene-storage \
  quay.io/decentraland/dcl-one-gateway:main
```

## Access log

Both servers log each request to stdout in nginx's `combined` format followed by `$request_time` and
`$upstream_response_time` (seconds; `-` when no upstream was asked, a comma-separated list after a retry).
The scene storage server logs the connection's address and `-` for the referrer and the user agent.
