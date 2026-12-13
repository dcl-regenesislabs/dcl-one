# Production images

The root flake builds Linux AMD64/ARM64 images; LiveKit, PostgreSQL and NATS
are external. Explorer images: pipeline.

| Output (local tag) | Command | State |
| --- | --- | --- |
| `image-apis` (`foundation-apis:nix`) | `catalyst serve`, `index`, `pulse`, `schema`; `cast-bot`; `catalyst-message-router` | `/data`; PostgreSQL, blobs |
| `image-sites` (`foundation-sites:nix`) | `sites-server` | `/data` |
| `image-sites-polygon-credits` (`foundation-sites-polygon-credits:nix`) | `sites-server`, its Shop settling credits on Polygon through dcl-one's own CreditsManager | `/data` |
| `image-gateway` (`foundation-gateway:nix`) | `gateway` (8080) | `/tmp` |
| `image-profile-images` (`foundation-profile-images:nix`, in `legacyPackages`) | `catalyst profile-images`; `avatar_render` under lavapipe | `/data` (`serve`'s blobs), `/tmp`; PostgreSQL |
| `image-wearable-validator` (`foundation-wearable-validator:nix`, in `legacyPackages`) | the wearable validator job and `item_render` under lavapipe | `/tmp`; the node's builder API and root |
| `image-multiplayer` (`foundation-multiplayer:nix`) | `catalyst-multiplayer`: the scene pod controller and its mint endpoint (5213, `/metrics` on 5009) | none |
| `services/catalyst/scene-supervisor/Dockerfile` | `catalyst-scene-supervisor` (9090), the scene pod's sidecar | `/run/scene-control`, `/run/scene-supervisor` |
| `image-scene-insights` (`foundation-scene-insights:nix`) | `catalyst-scene-insights`: the creator read API over the scene telemetry store (5000; `/health/live`, `/health/ready` on 5001) | none |

- Set the same `NATS_URL` on every API replica. A deployment running one brokerless `catalyst serve` must explicitly set `SERVE_STANDALONE=true` before starting the image. This setting accepts lowercase `true` or `false` and defaults to `false` when omitted.

- Stop the old primary before starting its replacement. Once the new primary is running, an API replica can take over four cleanup jobs with `COMMS_CLEANUP_STANDBY=true`. All serving replicas are eligible for the separate SQL-only `comms-webhook-compaction` lease. It requires a session-affine PostgreSQL connection even on a plain API replica. With leases disabled, compaction runs locally on each replica. Disable the standby before rolling back the primary. See [standby requirements and rollout](../../docs/adr/2026-12-02-comms-cleanup-standby.md).
- An API replica with `FLEET_JOBS_STANDBY=true` contends for every fleet job lease, so the jobs keep running while the primary is down. It serves no `/ws` and is not a second primary. Give it the primary's settings, key files and storage mounts, and run both on one build: stop the standby, replace the primary, start the standby. See [fleet-jobs standby](../../docs/adr/2026-12-11-fleet-jobs-standby.md).
- `CONNECTOR_ROLE_LEASED=true` (default false) puts the primary's connector role under a job lease: a lost lease session closes every `/ws` socket until the primary has the lease again. It does not allow a second primary. See [the connector role under a lease](../../docs/adr/2026-12-11-connector-role-lease.md).
- Probe each API replica at `GET /health` for readiness. HTTP 503 means a required replica check failed. The JSON body also reports shared dependencies for alerting. See [Catalyst API readiness](../../docs/adr/2026-11-24-serve-readiness.md).
- Run API, indexer, Pulse and migrations from one `apis` digest; domain crates are not separate services.
- Translation has no built-in upstream under any posture. An operator sets
  `TRANSLATE_BACKEND_URL` to a standalone translation engine's base address,
  without `/translate`; an empty `TRANSLATE_BACKEND` selects HTTP when that URL is set.
  `/autotranslate-server/translate` keeps its local cache and forwards uncached
  text to that service's `/translate` endpoint. Translation stays disabled unless
  an operator configures an engine. Isolated postures still restrict the engine
  to a local service or this node's own host.
  The upstream must be the standalone translation service or a LibreTranslate instance,
  never this node's own hostname. Change the upstream before any DNS cutover that
  points `autotranslate-server.decentraland.org` at this node, to avoid forwarding loops.
  The service must be reachable over HTTPS. Explicit environment values override
  posture defaults; set `TRANSLATE_BACKEND=disabled` to turn translation off (HTTP 503).
- PostgreSQL connections from the `apis` image (the message router included) use TLS whenever the
  server offers it, without checking its certificate, and fail if that handshake fails. This
  default (`prefer`) only stops passive eavesdropping: an on-path attacker can refuse TLS.
  `sslmode=require` (or `PGSSLMODE`) refuses plaintext but checks no certificate either; `disable`
  and `allow` turn TLS off. Refused before connecting: `verify-ca`, a root certificate
  (`sslrootcert`, `ssl-root-cert` or `ssl-ca` in the URL, or `PGSSLROOTCERT`) with `prefer` or
  `require`, and an unrecognised `PGSSLMODE`. `catalyst serve` and `catalyst index` log the mode
  they connect with.
- The APIs image carries the community chat message router at `/bin/catalyst-message-router`
  (`.#message-router`, `infra/packages/message-router.nix`: the catalyst workspace member built
  with `--features livekit`, from the same patched SDK and libwebrtc as `cast-bot`, its notices
  at `share/doc/catalyst-message-router/libwebrtc-LICENSE.md`). `serve` does not start it: run
  one container of the same digest with the entrypoint `/bin/catalyst-message-router` and no
  command, one replica, restarted whenever it exits (it exits non-zero when it cannot stay in the
  room). It needs `DATABASE_URL` (after `schema`), `MESSAGE_ROUTER_TOKEN_URL`
  (`<serve>/internal/message-router/token/v1` at serve's private address: https, or http to a
  private IP or loopback), `MESSAGE_ROUTER_KEY` or `MESSAGE_ROUTER_KEY_FILE`,
  `MESSAGE_ROUTER_REPLICA=0`, and `MESSAGE_ROUTER_LIVEKIT_URL` when the SFU has a private
  address (unset, it dials the URL the gatekeeper hands out); set `MESSAGE_ROUTER_METRICS_BIND=0.0.0.0:5007`
  for an outside health probe of `/health/ready`. `serve` takes the same `MESSAGE_ROUTER_KEY` and
  `MESSAGE_ROUTER_IDENTITY_PREFIX=message-router-prd` on decentraland.org, `message-router-dev`
  elsewhere, the identities the Explorer trusts. The image smoke test runs its `--help`
  ([message router](../../services/catalyst/docs/comms/comms-crate.md#message-router)).
- `image-multiplayer` is built and published by `multiplayer-images.yml` for linux/amd64 and
  linux/arm64 to `QUAY_MULTIPLAYER_REPOSITORY`; its smoke test runs `--help`. Its configuration is the
  `MULTIPLAYER_*` environment (`services/catalyst/multiplayer/src/config.rs`) and
  `AUTHORITATIVE_SERVER_PRIVATE_KEY` or `_FILE`; set `MULTIPLAYER_METRICS_BIND=0.0.0.0:5009` for an outside
  probe of `/health/ready`, which fails once no reconciliation pass has completed for three intervals plus
  5 minutes. Rollout order: the gatekeeper with the strict scene room routes (`GET /v1/scene-rooms`) and a
  `MULTIPLAYER_ENGINE_IMAGE` digest built with `--require-pulse-grant` must be live first. Against a
  gatekeeper without those routes no pod ever stops (every roster is unreadable); an engine without the flag
  exits on its arguments and its pod crash-loops while its room has players. The scene namespace's admission
  policy, RBAC and network policies are prerequisites of the mint endpoint (`mint.rs` module docs).
- The scene supervisor image is built by Docker, not the flake: a release build of the one crate
  on Debian's distroless `cc` base (glibc, CA bundle, no shell), as `65532:65532`, entrypoint
  `/usr/local/bin/catalyst-scene-supervisor`. It needs `MINT_URL`; its other settings default to
  the scene pod's mounts (`services/catalyst/scene-supervisor/src/config.rs`). With a read-only
  root it writes only two emptyDirs: `/run/scene-control` (`SCENE_CONTROL_DIR`, shared with the
  engine, which runs as the same UID and `fsGroup` in the scene pod and can rewrite that
  directory, so the supervisor opens the 0660 FIFOs without following symlinks) and
  `/run/scene-supervisor` (`SCENE_ENGINE_STARTS_PATH`'s directory, mounted in the supervisor
  alone); setup exits 1 when the start count cannot be written. It reads
  `/etc/scene-pod/annotations` (downward API) and the projected tokens under
  `/var/run/secrets/tokens`. `scene-supervisor-images.yml` builds and smoke-tests both
  architectures and publishes to `QUAY_SCENE_SUPERVISOR_REPOSITORY`.
- `image-scene-insights` is built and published by `scene-insights-images.yml` for linux/amd64 and linux/arm64
  to `QUAY_SCENE_INSIGHTS_REPOSITORY`; its smoke test runs `--help`. Its configuration is the `SCENE_INSIGHTS_*`
  environment ([crate README](../../services/catalyst/scene-insights/README.md)); it holds the telemetry store's
  reader password and nothing else secret. Open 5000 to the gateway alone (it trusts the gateway's single
  `X-Real-IP`, `SCENE_INSIGHTS_TRUSTED_PROXY_CIDRS`) and probe 5001.
- The APIs image has no SDK Play embed (`PLAY_EMBED_DIR` unset) and no `scene-build.wasm`.
- Profile pictures are drawn by `catalyst profile-images`, a process beside `serve`
  ([decision](../../docs/adr/2026-12-01-profile-image-worker.md)). The APIs image does not carry its
  renderer, the Explorer's `avatar_render`; the profile-images image does (`.#image-profile-images`,
  `infra/containers/profile-images.nix`, which Nix builds on AMD64 and ARM64): the same `catalyst`, the renderer and its
  scene sidecar built by `infra/packages/avatar-render.nix`, and Mesa's software Vulkan driver, lavapipe,
  so it needs no GPU. Run it from the same commit as the APIs image. `profile-images-images.yml` builds
  it for linux/arm64 alone and publishes it to `QUAY_PROFILE_IMAGES_REPOSITORY`. On `main` it runs for
  every commit that changes its `catalyst`, its renderer's Nix inputs or the image. A push replaces a run
  still pending, as in the other image workflows, so a commit can end with no build: pair the image with
  an APIs commit by the newest build at or before it only after checking that no later commit's run was
  cancelled or failed. A change to the Explorer's own files alone (its Rust source, vendored crates and
  scene runtime) or to build tooling alone reaches the image with the next such commit: the pairing is
  about the `catalyst`, and the renderer may trail its commit. Its smoke test runs `profile-images --help`
  and draws a base avatar in the image with a read-only root and two CPUs, up to three attempts. It caches
  the renderer and the renderer's third-party crates (`.#avatar-render.deps`) by their derivations, and
  reuses the APIs image's compiled `catalyst` and its dependencies from `apis-sites-images.yml`'s caches,
  so an Explorer source change recompiles only the Explorer's own crates. While it compiles the renderer,
  a `catalyst` that no APIs entry holds compiles in a second job, on a runner of its own, and reaches the
  image as an artifact of the run. Pull requests build it when its packaging changes. It sets
  `PROFILE_IMAGES_AVATAR_RENDER_BIN`, `PROFILE_IMAGES_RENDER_BATCH=1`, `STORAGE_ROOT_FOLDER=/data/content`
  and `PROFILE_IMAGES_CACHE_DIR=/tmp/profile-images` (the renderer's scratch and downloaded wearables), so
  the worker must see the tree `serve` reads, and needs a writable `/tmp`. Where one volume holds `/data`, mount
  `serve`'s blob volume there. Where `/data` is a per-pod volume, as in the Kubernetes deployment, mount the shared
  content volume at `/data/content/contents` as `serve` does, and keep `/data` writable for the worker's home
  directory and the store's other trees. That volume is `ReadWriteMany` (Amazon S3 Files, in the
  [node volume layout](../../docs/adr/2026-11-24-node-volume-layout.md)), so a worker on any node stores what `serve`
  on another reads. Its entrypoint is `tini`, which runs
  `catalyst` and reaps the renderer's script sidecar: the renderer does not wait for it, so each run would
  otherwise leave a zombie under `catalyst`. Its home directory is `/data`, as the APIs
  image's, and Mesa's shader cache defaults to a folder under the home directory, so the image sets
  `MESA_SHADER_CACHE_DIR=/tmp/mesa-shader-cache` to keep it off `serve`'s volume. It also needs `DATABASE_URL` (after
  `schema`) and the content URL settings `serve` has. lavapipe starts one thread per processor of the
  host, not of the container: set `LP_NUM_THREADS` to the container's CPU limit, in Kubernetes
  `valueFrom.resourceFieldRef: {resource: limits.cpu}`, which rounds up to whole CPUs. Its listener,
  `PROFILE_IMAGES_METRICS_BIND` (`127.0.0.1:5009`), answers `/metrics` and its health check, `/health`:
  200 once the worker has reached the database and 503 with the reason before that, while the database
  is unreachable and after a renderer that could not start. Probe `/health` for readiness. It is not a
  restart signal: a worker that cannot reach the database answers 503, and restarting it does not mend
  the database. `/health/ready` gives the same answer and `/health/live` answers 200 while the process
  is up, for probes already set on those paths. A probe or a scraper outside the pod cannot reach a loopback address:
  set the bind to the pod's (`0.0.0.0:5009`), as for Pulse and the message router, and restrict access
  to that port. Set
  `PROFILE_IMAGES_RENDER_ENABLED=true` on `serve` only where such a worker runs: `serve` then queues a
  picture nobody stored and waits for the worker, and answers 503 while none draws it. Each such wait holds
  one of `serve`'s 16 picture productions for up to 25 s, so with the switch on and the worker down,
  16 waiting readers make every other picture that is not stored answer 503, those the origin could serve
  included (a known gap, in the decision record). The warming of listed faces queues its jobs and does not
  wait. A drawn picture does not
  age out, so set `PROFILE_IMAGES_CACHE_MAX_BYTES` on the worker as well as on `serve` (0, the default,
  keeps every picture ever drawn): each process evicts only after its own writes, the worker after the
  pictures it draws and `serve` after the origin's pictures it copies. Several workers on
  one database are safe, and each runs one renderer process at a time: capacity is the number of workers,
  which an autoscaler (KEDA) is to set from the backlog (the job table, or the workers' gauges
  `profile_images_jobs_open` and `profile_images_jobs_oldest_due_seconds`). `PROFILE_IMAGES_RENDER_MAX_CONCURRENT`
  is gone and is ignored where it is still set. Keep one worker up where `serve` has
  `PROFILE_IMAGES_RENDER_ENABLED`: a reader waits 25 s at most, and deployments stop queuing jobs once no
  worker was seen for seven days. `tooling/profile-images-smoke.py` runs `serve` and this image that way,
  on one PostgreSQL and one blob volume, and draws two real profiles through `serve`'s route: one queued by
  its deployment, one by its reader (the ARM run of `profile-images-benchmark.yml`; the label
  `profile-images-image-arm64` runs that check without the benchmark).
  With `PROFILE_IMAGES_ORIGIN_URL` set (the mirror posture's), the worker draws only the profiles deployed
  on its node: it asks the peers sync takes profiles from for each entity first and leaves the ones they hold to
  the origin, so it needs to reach those peers too, and to see sync's settings as `serve` sees them:
  `SYNC_ENABLED` and `READ_THROUGH_ENABLED` (with both off it asks no peer), `SYNC_SOURCE`, `SYNC_FROM_DAO`
  with `ETH_RPC_URL` and `ETH_NETWORK` (the DAO catalyst list), and `PUBLIC_URL` and `CONTENT_URL` (on a
  node in that list, without them it would ask itself and draw nothing).
  On a host without a GPU set `PROFILE_IMAGES_RENDER_BATCH=1`: measured under software Vulkan, one avatar to
  a run draws a backlog 2.4 to 3.6 times faster than the default runs of eight.
  On a stop signal the worker lets its renderer finish for 20 s and then gives its jobs back, so
  allow it at least 30 s before it is killed (scaling in included): a killed worker's jobs wait for their
  leases, the renderer's time limit plus a minute.
- The wearable validator runs from its own image (`.#image-wearable-validator`,
  `infra/containers/wearable-validator.nix`): the job (`infra/packages/wearable-validator.nix`, Node 24 with the job,
  its rule book and their production dependencies) and the Explorer's `item_render` from the same renderer build as
  the profile-images image (its `item` output, so neither image carries the other's renderer), under lavapipe. Its entrypoint is `tini` and its command `wearable-validator-job`;
  `/bin/wearable-validator-self-test` checks a deployed container (services/wearable-validator/docs/deployment.md).
  The job runs as root so it can start `item_render` as the image's unprivileged account (`ITEM_RENDER_USER`,
  1000:1000), which parses creators' files and cannot read the job's secrets; its home, downloads and Mesa shader
  cache are under `/tmp`, so it runs with a read-only root and a writable `/tmp`. Set `LP_NUM_THREADS` (4 by default)
  to the container's CPU limit as for the profile-images image. `profile-images-images.yml` builds it in a job of its own
  after that image, for linux/arm64, runs the self-test's render part in it (a fixture hat drawn on its own for both
  body shapes, no secrets) and publishes it to `QUAY_WEARABLE_VALIDATOR_REPOSITORY` when that variable is set; its
  failure neither holds nor fails the profile-images image. Pair it
  with the APIs image of the same commit: the job speaks the builder's validator routes.
- The APIs image carries `cast-bot` (`.#cast-bot`, `infra/packages/cast-bot.nix`), the LiveKit
  participant `serve` starts once per Cast presentation, and sets `CAST_BOT_BIN` to it, so
  `POST /cast-presenter-service/presentations` does not answer 503
  ([ADR](../../docs/adr/2026-11-17-cast-presenter-bot-process.md)). It is a package of its own:
  `catalyst` never links libwebrtc. Its build takes the Explorer's patched LiveKit SDK
  (`infra/packages/patched-source.nix`) and the prebuilt libwebrtc of the SDK's `WEBRTC_TAG`,
  fetched ahead by hash and passed as `LK_CUSTOM_WEBRTC`; Linux compiles the bridge with
  clang 21, as the Explorer's package does. The image smoke test runs it once.
  That libwebrtc links Chromium's FFmpeg statically (LGPL-2.1-or-later, configured without its
  GPL parts) and enables the H.264 and H.265 codecs, as the Explorer's own copy does. The image
  carries the notices at `share/doc/cast-bot/libwebrtc-LICENSE.md` in the package. FFmpeg's
  corresponding source is Chromium's `third_party/ffmpeg` at the revision the `DEPS` of WebRTC
  commit `a545de4` pins (the archive's tag, `webrtc-a545de4-prefixed-2`). `cast-bot` itself is
  built from this tree, so it can be relinked against a modified libwebrtc.
- Cast client composition: `CAST_PRESENTER_PUBLIC_URL=https://cast-presenter-service.<base domain>`
  on the APIs lets a client that composes the slides fetch the slide pictures (the Unity
  Explorer fetches them only from that host); unset or blank, clients show the bot's slide
  track ([ADR](../../docs/adr/2026-11-20-cast-client-composition.md)). The host needs a DNS
  record that points to the gateway and a certificate that covers it. Post-deploy check:
  `curl -s -o /dev/null -w '%{http_code}\n' https://cast-presenter-service.<base domain>/presentations/x/slides/x.png`
  prints `404`, the API's answer for an unknown slide; a DNS or TLS error or a `502` means that
  the host does not reach the API. The Cast presenter's sessions live in the memory of one
  `serve` process, so only the primary (`FLEET_JOBS_ENABLED=true`) mounts
  `/cast-presenter-service`; an API replica answers `404` there. With more than one API
  process, set `GATEWAY_PRIMARY_UPSTREAMS` on the gateway to the primary's address: it then
  sends `/cast-presenter-service`, `/ws` and the connector hosts' `/ws` to it. The setting
  takes one address, and the gateway warns at start when `GATEWAY_APIS_UPSTREAMS` lists
  several servers and no primary is named. Without it, most slide requests answer
  `404` and a client that composes the slides draws a black one. Presentations stop while
  the primary is down, as `/ws` does.
- Workflows are `<component>-<task>.yml`; Quay variables `QUAY_<COMPONENT>_REPOSITORY` hold full destinations without tags.
- Tags: `sha-<full-commit>[-<arch>]`, `main`, `v*` (not Bevy). Bevy SHA tags can change on replay: pin `repository@sha256:<digest>`.
- `image-sites-polygon-credits` is the Sites build with `VITE_SHOP_CHAIN_ID=137` and `VITE_SHOP_CREDITS_MANAGER` set to dcl-one's Polygon manager (`infra/containers/images.nix`, `shopSettlement` in `infra/packages/sites.nix`): the Shop's checkout and `/create`'s publication fee both settle through it, and `/auth` reviews credits purchases signed for it. The plain `image-sites` is unchanged, and keeps Decentraland's hosted manager everywhere. It is published to the Sites repository under its own suffix only (`sha-<full-commit>-polygon-credits`, `main-polygon-credits`), and names its settlement in `/shop-settlement.json` and the `org.decentraland.shop.*` labels.

## API process count

Set `FLEET_API_PROCESSES` on every `serve` process, the primary included, to the number
of `serve` processes the gateway spreads API requests over. It defaults to 1. Change it
in the same rollout that changes the replica count.

A limit on one identity that is kept in process memory is divided by it, rounded up and
never below 1, so the node's total is about the configured value and never below it:

- charge lookups per wallet (`GET /credits/authorize/{salt}`, 120 a minute);
- uploads in flight per client address (`MAX_CONCURRENT_UPLOADS_PER_SOURCE`), for content
  and worlds uploads;
- upload bytes in flight per client address (`MAX_IN_FLIGHT_UPLOAD_BYTES_PER_SOURCE`),
  never below one maximum-size upload of the route (content `MAX_UPLOAD_TOTAL_SIZE`,
  worlds 350 MiB).

The node's total is above the configured value in these cases:

- Rounding: 4 uploads among 3 processes is 2 each, 6 for the node. With more processes
  than the limit has units, each process still admits one, and the node's total is the
  process count.
- Upload bytes left unset: each route's default is one maximum-size upload, which is
  already the floor, so every process keeps it whole and the node's total is the process
  count times that upload.
- Upload bytes set at or below one maximum-size upload of a route: not divided on that
  route. A set value is at least 350 MiB, so on the content route this is every value up
  to `MAX_UPLOAD_TOTAL_SIZE`.
- Upload bytes set below the process count times one maximum-size upload: each process
  keeps one such upload.

To hold a byte budget for the node, set it to the process count times one maximum-size
upload or more.

The gateway does not pin a client to a process, so a divided limit is a ceiling: an uneven
spread gives a client less than the configured value. With an upload share of 1 (the
default 4 among four processes or more), two uploads of one address get a 429 for the
second whenever both reach the same process; raise `MAX_CONCURRENT_UPLOADS_PER_SOURCE` to
twice the process count to give each process 2.

A process the gateway stops sending to, or one restarting in a rollout, takes its share
with it: the others keep theirs, so a client gets less than the configured value until it
returns. With two processes that is half.

Each process reports the count it applies as `apiProcesses` in its `/health` answer. A
value that differs from the processes that run means the setting did not follow the
replica count.

Left unset with several processes, each process applies the whole limit and a client gets
it once per process. Set higher than the processes that run, clients get less than the
configured limits.

Not divided: the limits kept in the shared store (`ops.rate_limit_buckets`), which are
one budget for the node, and the upload totals that bound one process's memory and spool
(`MAX_IN_FLIGHT_UPLOAD_BYTES`, `MAX_CONCURRENT_UPLOADS`, `MAX_IN_FLIGHT_UPLOAD_FILES`).
The [fleet-wide limits decision](../../docs/adr/2026-12-02-fleet-wide-rate-limits.md)
states which limit is of which kind.

### Limits with several API processes

Three kinds of limit exist, and each behaves differently when `serve` processes are added:

- **One budget for the node.** Kept in `ops.rate_limit_buckets`, so adding processes does
  not raise it: Social's key-package claims, message blob budget, direct messages,
  community federation calls and community post content uploads; Shop's trade posts,
  studio grants, federation calls, tip forwards and Wert signing requests;
  Explore's place reports and poster uploads; the player report evidence budgets per
  client address; content deployments per pointer, for an entity of at most 1,000
  pointers. `DATABASE.md`, "Shared rate limit buckets", lists each scope with its
  value. A spend waits at most 250 ms for the database; past that the process applies its
  own in-memory budget of the same size, so a slow database loosens these limits toward
  once per process and never blocks a request. `fleet_rate_limit_store_unavailable_total`
  counts those spends; alert on its rate.
- **Divided by `FLEET_API_PROCESSES`.** Charge lookups per wallet, uploads in flight per
  client address and upload bytes in flight per client address ("API process count"
  above).
- **Once per process.** Each process applies the whole limit, so the node admits it times
  the process count. Among them: the tip route's loose budgets per client source, the cap
  on distinct pointers deployed inside a type's window, the pointers of an entity that
  names more than 1,000, Social's sockets per account and subscription rate (the gateway
  sends one client address to one process for `/social-rpc`, so a client on one address
  meets one process's limits), the
  builder's request budgets per wallet and per source address, its video uploads and its
  validator calls per address, and the upload totals that protect one process's memory.

`services/catalyst/tests/fleet_limits_two_serve.rs` starts two `serve` processes on one
database and checks three limits of the first kind (direct messages, trade posts, report
evidence slots) and one of the second (charge lookups).

## PostgreSQL connections

Every process opens its own connections, so the server must admit their sum. The most each
holds at once:

| Process | Connections |
| --- | --- |
| `catalyst serve`, primary (`FLEET_JOBS_ENABLED=true`) | `PG_POOL_SIZE` (60) + 4, plus the sync pool with `SYNC_ENABLED=true`: `SYNC_PG_POOL_SIZE`, or a third of `PG_POOL_SIZE` between 2 and 16 |
| `catalyst serve`, API replica (`FLEET_JOBS_ENABLED=false`) | `PG_POOL_SIZE` + 4; it never holds the `sync` lease, so it opens no sync pool |
| `catalyst serve`, fleet-jobs standby (`FLEET_JOBS_STANDBY=true`) | As the primary: it can hold the `sync` lease |
| `catalyst index` | `PG_POOL_SIZE` + 4 |
| `catalyst pulse` with a deployment audience | 2 |
| `catalyst-message-router`, each replica | `MESSAGE_ROUTER_DB_MAX_CONNECTIONS` (4) |

The 4 are the connections a process holds beside its pool: the job lease session, the credits
balance listener (two while a stalled one closes) and the lock session of an index build. A pool
opens connections as requests need them and closes one idle for 60 s, so the table is a ceiling,
not what an idle node holds.

With the defaults, one primary that syncs, three API replicas and an indexer can hold
80 + 3 × 64 + 64 = 336 connections, beside Pulse and the message router. A PostgreSQL left at
`max_connections = 100` admits 97 of them. Set `PG_POOL_SIZE` on each process and
`max_connections` on the server so the sum fits, with room for migrations, `psql` and monitoring.
`PG_POOL_SIZE` has no measured value for a replica yet; the pool's use under production load is
what to size it from.

At startup `serve` logs what it can open and what the server admits to its role (the server's
`max_connections` less its reserved slots, lowered by the role's or the database's
`CONNECTION LIMIT`). It warns when its own ceiling plus `PG_POOL_SIZE` + 4 for each of the other
`FLEET_API_PROCESSES` is more than that; `catalyst index` warns about its own ceiling. Neither
refuses to start: the check cannot see the other processes' settings, or the limit of a pooler in
front of the server.

Past the server's limit PostgreSQL refuses the new connection. The pool keeps trying for its
acquire timeout, 10 s, and the request then fails as it does while the database is unreachable.
A request also waits those 10 s when every connection of its own pool is in use.

## Magic account deletion

Set `MAGIC_CLIENT_ID`, `MAGIC_SECRET_KEY_FILE`, and
`ACCOUNT_DELETION_ALLOWED_ORIGINS` on the APIs deployment to enable
`DELETE /auth-api/accounts` from the browser. The origin list is
semicolon-delimited and empty by default. Set it to the exact URLs that
serve Account Settings, for example
`https://decentraland.org;https://account.decentraland.org;https://play.decentraland.org`
for those production front ends.

Set the same hourly limits on all API replicas. `ACCOUNT_DELETION_WALLET_LIMIT`
defaults to 3, `ACCOUNT_DELETION_NETWORK_LIMIT` to 20 and
`ACCOUNT_DELETION_GLOBAL_LIMIT` to 120. A zero limit refuses all attempts.

## Sites Explorer build input

Sites bundles our Bevy web build under `/play/`; no other engine is used.

Sites also serves the runtime component gallery (`library/ui/gallery`, [README](../../library/ui/gallery/README.md)) under `/ui-gallery/`: `infra/packages/ui-gallery.nix` builds its hosted mode from `library/ui` with the package's pinned pnpm dependencies, and `infra/packages/sites.nix` links it into the client directory, so the server answers it as static files before its routes. The gateway sends `/ui-gallery` and `/ui-gallery/` to Sites. Its pages carry `noindex`. Only a Sites deploy from main publishes a change to it. An images build that can publish (main push, tag, manual run on main with publish) passes only with a key-scan receipt for the gallery bytes it ships (`tooling/ui-gallery-receipt.py`): a run of the trusted `ui-library-key-scan.yml` on the default branch, for the head or the newest ancestor that changed a gallery input, whose log names the commit and the `ui-review-<sha>` artifact it scanned, and whose artifact holds identical bytes ([ADR](../../docs/adr/2026-11-20-ui-gallery-on-sites.md)).

- `--production` imports only a fully successful main CI artifact and rejects `--from-build`.
- Dev and PR images may import once the web job uploads its artifact, or `--from-build` a local `make bevy-web`.
- A PR that changes no engine input (engine source, protos, HUD, build scripts) takes the newest main build that uploaded its web app and has not failed, validated against the commit that built it (`--trust-inputs` in the PR image build); a PR that does gets its own Bevy run and waits for that exact build. The bindings must match the tree either way.
- `PLAY_WEB_DIR` is a build input only. The imported files must carry no Nix store
  references: a WASM compiled inside a Nix shell embeds its toolchain's store paths, and
  imported from the store those paths would add the Rust closure (4 GiB) to the Sites
  image. The import refuses such an artifact; build it outside the store or with
  `--remap-path-prefix`.
- Image CI runs `--prepare-production RECEIPT`, then `--verify-production RECEIPT` before publishing.
- Rerun both PR workflows on the same merge SHA.
- Expired artifacts (main 90 days, PRs 7): `gh workflow run bevy-explorer-ci.yml --ref main`.

## Build and test

Linux, Nix 2.34+, Docker, Git LFS, `gh` authenticated:

```sh
git lfs pull && mkdir -p .cache/images
python3 tooling/fetch-play.py --production
export PLAY_WEB_DIR="$(python3 tooling/fetch-play.py --print-directory)"
nix build .#image-apis --out-link .cache/images/apis
nix build --impure 'git+file:.?lfs=1#image-sites' --out-link .cache/images/sites
docker load --input .cache/images/apis && docker load --input .cache/images/sites
python3 tooling/image-smoke.py
```

## Build and transfer reuse

- PRs build and smoke-test AMD64 only unless they change an
  architecture-sensitive input (the `arches` job in `apis-sites-images.yml` lists
  them); main, tag and manual runs build both architectures. Before the APIs image
  compiles, the build builds the Sites dependencies, so those failures report
  within minutes.
- Image caches separate Catalyst dependencies, Sites dependencies/toolchain and
  the compiled API (`catalyst` and `cast-bot`), Sites app and UI gallery (`ui-gallery`) runtime closures, keyed by exact Nix derivation
  identities and architecture. The Sites app (`sites-app`) is the compiled server and
  client with their production dependencies; the Explorer build and the docs media are
  assembled beside it as their own store paths, so neither changes its identity or its
  image layer. Its cache entry also holds the app of `image-sites-polygon-credits`
  (`sites-app-polygon-credits`), so an exact hit leaves neither Sites build to compile.
  The UI gallery is a separate entry: a change to `apps/sites` or to the gallery alone misses
  only its own entry, while a change to the `library/ui` sources both compile (components,
  foundations, `apps/hud`, `library/explorer-core`, their tests included) misses both.
  A compiled closure restored under its exact identity skips that
  package's dependency restore, import and toolchain build: nothing is left to compile.
  Container revision labels are still rebuilt for each commit. `cast-bot` has no
  dependency cache: when the APIs entry misses, it compiles whole beside `catalyst`.
- In Bevy CI the compile job (`apis-sites-compile.yml`) runs beside the web build, and
  the image build starts after both. The compile job looks for the three compiled closures
  under their exact keys without a download. When one is missing and this run can save it
  (the first attempt of a main push or of a PR), the job compiles the packages and saves
  the five cache groups, with the keys, the export checks and the save gate of the image
  build. The image build restores them and has nothing left to compile. Without a saved
  entry it compiles the packages itself, as tag and manual builds do. An entry holds the
  output of one derivation, so its content does not depend on which job saved it; the
  compile job saves before the image smoke tests.
- Successful main builds save trusted caches. PR builds save only their explicit
  PR namespace and merge-ref scope, the image build after its smoke tests. PR dependency caches
  may fall back from an exact main identity to the newest main entry of the group;
  a stale hit saves its replacement. Same-digest main hits need no duplicate save.
  A stale Catalyst hit reuses vendored sources; changed dependency derivations still
  compile from scratch. The fallback downloads the whole dependency archive.
  Main and tag builds require exact main identities and never select PR namespaces.
  The APIs, Sites app and UI gallery runtime caches require an exact identity for every event.
- A Sites cache miss rebuilds the pnpm dependency sets; the Node toolchain
  substitutes from cache.nixos.org on both architectures.
  Fully cold ARM64 main/tag dependency builds have not been timed. They retain the
  100-minute job limit; a timeout saves no replacement cache, so another run may
  also start cold and publication remains blocked until a successful build.
- Cache quota and idle eviction apply; dependency keys remain stable across
  source-only changes. Runtime caches exclude Cargo target trees. Hosted image
  jobs fetch Sites content and page media plus shared UI fonts from Git LFS and remove unused SDKs only when
  the runner starts with less than 50 GiB free. Smaller hosted disks still need
  that cleanup; larger runners skip it. Jobs log disk space before and after
  this check, memory before checkout, and disk space after cache import and image
  loads. After the Bevy artifact import, one `--impure` evaluation builds the three images;
  the APIs archive is written while Sites compiles, and it loads into Docker beside
  the Sites archives.
  Cache keys and export (`.`) and image builds (`git+file:.?lfs=1`) must resolve the
  same Catalyst, Sites app and UI gallery derivations. The Catalyst fileset takes from
  `library/` only what the backend build reads (the `dcl-*` crates, `vendor/rusty_enet`, the
  protocol sources and the OpenAPI documents), none of it LFS-tracked. Before each export,
  the job evaluates both references, using the image build's `--impure` mode for its
  ref. A mismatch or evaluation failure stops export before a second compilation.

- Closing a PR removes caches for its merge ref through a workflow that never
  checks out PR code. An hourly trusted sweep also removes uploads that finish
  after closure and, on main and open PR refs, retains only the newest smoke snapshot
  and Rust dependency cache per key prefix and platform. Image caches retain the
  two newest entries per group, architecture and ref. Older `v*` tags can miss their
  exact main cache after those generations are pruned and rebuild cold.
  Normal image builds upload only on their first attempt. Main must still match
  the built commit; PRs must still match the event's PR head SHA. Advancing main can
  regenerate a PR merge ref without suppressing a save for the unchanged PR head.
  Keys still describe the actual built derivations. A head change during
  export/upload can leave a late older entry;
  two generations reduce that race's impact but cannot guarantee an exact hit.
  Unrelated cache families are excluded from image retention.
- The Rust test and release-proof jobs cache dependency artifacts only
  (`Swatinem/rust-cache`): first attempts on main save, pull requests read, and the
  workspace crates rebuild on each run. The Explorer's native jobs key their
  `target` trees on the compiler, the tool environment, the Cargo inputs and the
  workspace tree (`tooling/bevy-target-cache.py`). The trees hold the workspace crates,
  so a job compiles only what a change reaches. The jobs fall back to the newest cache
  of the same dependencies, then of the same compiler. First attempts on main save an
  entry for each change of the workspace; a pull request of this repository saves one
  entry only when main has none for its dependencies. The smoke job keeps its full `target` snapshot.
  Cache pressure is logged by the sweep; quota and idle eviction still apply between sweeps.
- Imports use `--no-check-sigs`. GitHub cache scopes are shared across workflows;
  exact keys limit fallback but do not authenticate the writer. Publishing refs
  must run only trusted code with access to cache writes.

The [image cache policy ADR](../../docs/adr/2026-11-08-image-cache-policy.md)
describes cache scope, trust boundaries, stale-entry replacement and retention.

## Publication and runtime

- `QUAY_USERNAME`/`QUAY_TOKEN` robot secrets never enter builds or layers.
- PRs only build; `main` and `v*` publish; manual runs use the `publish` checkbox.
- Publication is not atomic: deploy APIs and Sites from one verified SHA or recorded digests.
- APIs and Sites set `COMMIT_HASH` to the build revision (`unversioned` outside git): APIs report it in `/about` and the status routes, Sites in `window.__DCL_PUBLIC__.commitHash`, which `/play`'s sign-in screens show as their build when the Vite build recorded none. A deployment's own `COMMIT_HASH` overrides it.
- APIs listen on 5210, Sites on 5212, as `1000:1000`. APIs need `DATABASE_URL`, posture, public URL, encryption key and integration secrets, and, behind the gateway, `HTTP_TRUSTED_PROXY_CIDRS` with the gateway's network ([gateway](../gateway/README.md)), without which signed requests on paths the gateway rewrites are refused and the transaction relay's per-client burst limit is off; Sites needs `CATALYST_URL`, `CATALYST_DATABASE_URL` and a session secret.
- Sites' `/download` takes two addresses from the deployment: `EXPLORER_INSTALLERS_URL` is the host of the Explorer launcher installers (unset, the page offers no installer, the home page's download call leads to `/download` and `/download_success` answers 404: the node serves none), and `DOWNLOAD_COUNTS_URL` is the JSON of the download counts per platform (unset or unreachable, the page shows no total and the home page shows "+400K").
- Sites' `/shop/cart` can send one document that a shared cache (a CDN) may keep: with `SHOP_CART_SHARED_CACHE=true` (off when unset) and `PUBLIC_CATALYST_URL` set (the document's links must not come from a request), a top-level navigation gets `Cache-Control: public, max-age=0, s-maxage=60`, `CDN-Cache-Control: max-age=60, stale-while-revalidate=300` and `Vary: Sec-Fetch-Dest`, without the visitor's session, wallet or language (`apps/sites/src/routes/shop/shared-cart.ts`). Browsers keep no copy. Turn it on only behind a cache that keys on `Sec-Fetch-Dest` and that a deploy purges.
- Behind the gateway, `/play` dials Pulse on the page's host. Pulse is UDP, which an HTTP-only front (a CDN proxy, a load balancer) cannot carry, so a deployment whose Pulse sits elsewhere sets `PUBLIC_PULSE_SERVER` (`host[:port]`, port 7743 when omitted) on Sites, which hands it to `/play` as `window.__DCL_PUBLIC__.pulseServer`. Where `/play` composes services from a base domain instead (a `decentraland.*` subdomain, or a `?baseDomain=` other than the page host), it ignores it. The engine writes the Pulse host into every link it syncs, so changing or removing `PUBLIC_PULSE_SERVER` later sends links that still carry the old host through the untrusted-link gate.
- Sites' blog (`/blog`) reads cms-server, the Contentful cache decentraland/sites reads: `BLOG_CMS_URL` is its full `<origin>/spaces/<space>/environments/<environment>` base. Unset, or with the CMS unreachable, the blog pages answer 503. TODO(cms-migration): point `BLOG_CMS_URL` at the in-tree catalyst CMS area once cms-server is migrated into dcl-one; today it is the external cms-server.
- Sites' sign-in (`/auth/login`) offers each option only when its public identifier is set, the same ones decentraland.org ships: `THIRDWEB_CLIENT_ID` (email codes), `MAGIC_API_KEY` (Magic's publishable key: Google, Apple, Discord, X) and `WALLETCONNECT_PROJECT_ID`. A different identifier signs the same account into a different wallet. Magic must allow the site's origin and `<origin>/auth/callback`. `FEATURE_FLAGS_ORIGIN` names the site whose `dapps-sign-in-primary-option` rollout lays it out (decentraland.org when unset). Locally, `tooling/dev.py` takes the three identifiers, and nothing else of the shell's, from the environment it is started in.
- `/play`'s PLAY AS GUEST uses a thirdweb guest wallet on `decentraland.*` hosts. Elsewhere the browser makes the guest's key and keeps only the sign-in it signs, so the guest gets a new wallet once that sign-in is within a day of expiring. On a deployment whose origin the thirdweb project allows, `/play?guestWallet=thirdweb` asks for the thirdweb guest instead; the browser keeps that guest's session, so later visits use it without the parameter. That choice stays with the browser until its site data is cleared, so an origin later dropped from the thirdweb project's allowlist needs that to go back to a local guest.
- Sites serves the email confirmation links under `/account` (`confirm-email-challenge`, `confirm-email`, `credits-email-confirmed`), so the node's `ACCOUNT_BASE_URL` is `<origin>/account`; a request on `account.<domain>` redirects there. `TURNSTILE_SITE_KEY` (Cloudflare Turnstile's public site key) shows the challenge and must pair with the node's `TURNSTILE_SECRET_KEY`; unset, the links confirm without one.
- Scene streaming keys (`/scene-stream-access`, the Admin Toolkit's "Live stream") are LiveKit Ingress RTMP endpoints: the APIs ask the external LiveKit's Ingress service for one and hand out the `url` and `stream_key` it answers. The deployment runs [LiveKit Ingress](https://github.com/livekit/ingress) beside its LiveKit server, both on one Redis: the server's config sets `redis` and `ingress.rtmp_base_url` (the public `rtmp://<host>:<port>/x` a streaming app pushes to), and the ingress config sets the same `api_key`/`api_secret` and `redis`, `ws_url` (the server's signaling URL), `rtmp_port` (public TCP) and `whip_port: -1` (the APIs create RTMP ingresses only). Without Redis, `/scene-stream-access` answers 500 (`ingress not connected (redis required)`); with Redis but no ingress process, it hands out keys that nothing listens for. The ingress refuses a stream with `server capacity exceeded` unless `cpu_cost.min_idle_ratio` of the machine's CPU (default 30%) stays idle after the stream's `rtmp_cpu_cost`. `tooling/dev.py` runs the same pair locally.
- Run `schema apply` (empty) or `schema migrate` as a job before the new API. Never reset an existing database.

Event poster upgrade: run `catalyst schema migrate` before deploying the API. Step `0050_explore_poster_avif` allows mirrored AVIF posters to be stored with their detected media type and preserves existing poster rows.

Sign-in identity upgrade: run `catalyst schema migrate` before deploying the API. Step `0051_explore_auth_identity_request_id` adds the nullable `auth_request_id` that binds a parked identity to its deep-link request; parked identities stay unbound. Sites binds only Creator Hub sign-ins, whose pickup must then send `x-identity-verifier`.

Curation committee index upgrade: run `catalyst schema migrate` before deploying the API. Step `0052_shop_committee_index` admits the `committee` index in `shop.chain_cursor`. The builder reads the curation committee from this index alone, so `MARKETPLACE_COMMITTEE_INDEX_ENABLED` is on unless turned off: supply an RPC for the Polygon chain the catalogue indexes (`MARKETPLACE_INDEX_CHAIN_ID_MATIC`) via `TRADE_RPC_URLS`, or `RPC_ENDPOINT_POLYGON` where that is the chain `ETH_NETWORK` pairs. The `island` and `journey` postures turn the switch off, so a node under one of them answers 503 on every committee decision until its operator sets it back to `true`. Until the walk has published its full history on that chain, every committee decision, `GET /v1/committee` and the curation console's committee list answer 503; [what the builder needs](../../services/catalyst/docs/builder.md) lists the rest.

Third-party registry upgrade: run `catalyst schema migrate` before deploying the updated index worker.
Use the mirror posture or set `MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED=true` and supply an RPC for
the Polygon chain the catalogue indexes (`MARKETPLACE_INDEX_CHAIN_ID_MATIC`) via `TRADE_RPC_URLS`, or
`RPC_ENDPOINT_POLYGON` where that is the chain `ETH_NETWORK` pairs. The shop's provider routes
(`/lambdas/third-party-integrations` and its `providers` and `managers` legs), the third-party
wearables of a holder and the builder read this index alone, on every chain, so they answer 503
until it publishes the full registry history.
On a Sepolia node that index walks Amoy's `TPRV3` from block 12,126,197, and nothing else answers
for the registry: let that walk publish before rolling this build out to the node. Enable
`MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED` on the index worker, wait for its publication,
then roll out the API. While the walk catches up, and whenever it stalls past the readiness window,
`/lambdas/third-party-integrations` and its `providers` and `managers` legs answer 503
`third-party-registry-index`, the third-party leg of `/explorer/{address}/wearables` and
`/lambdas/explorer/{address}/wearables` answers lamb2's 502 fetcher error for every holder, and the
builder's third-party routes answer 503. With the index switched off, the dedicated third-party
routes answer the same 503 as the provider routes: `/lambdas/users/{address}/third-party-wearables`
named or not, `/lambdas/collections/wearables-by-owner` with a third-party `collectionId`, and
`/explorer/{address}/wearables?thirdPartyCollectionId=…`, which asks for that leg alone. The
backpack with no provider named keeps its base and on-chain items and answers an empty third-party
leg, so a node that never enabled the index still dresses its players.
A node whose `MARKETPLACE_INDEX_CHAIN_ID_MATIC` names a Polygon chain its catalogue does not serve
holds another chain's registry: every registry read answers 503 there, as the builder's does.
The NFT worker supplies wallet holdings for open mappings.

The marketplace historical holdings API serves the subgraph worker at
`/v1/historical/*` on the marketplace gateway. Set `HISTORICAL_ADMIN_TOKEN_FILE`
to the credential corresponding to the worker's `subgraph-historical-api-token`.
The routes use the Ethereum and Polygon mainnet indexes. An existing
database needs schema step 0094 and the registry review repair before the
full Polygon history is available. Moving the marketplace API host to this
gateway preserves the worker's request paths.

The Wert card on-ramp (`POST /v1/wert/sign` under `/shop-api` and `/marketplace-api`)
needs four settings:
- `WERT_PRIVATE_KEY_FILE` and `WERT_PUBLICATION_FEES_PRIVATE_KEY_FILE`: Wert's 32-byte
  Ed25519 partner keys in hex. The plain variables are refused.
- `WERT_API_URL`: Wert's partner API, over https.
- `WERT_API_KEY`, or `WERT_API_KEY_FILE`.

Without them, the route answers 503 naming them. A partial set fails startup. The
route writes only its signing budget row (`ops.rate_limit_buckets`), so it answers while
`DATA_WRITES_ENABLED` is off.

The startup allow-list uses the node's marketplace and CollectionStore addresses, the
configured CreditsManager on `COLLECTIONS_CHAIN_ID`, and Builder's Polygon CollectionManager
for `publicationFees`. `WERT_EXTRA_CONTRACTS` adds comma-separated `network:address:target`
entries. Use `ethereum`, `polygon`, `amoy` or `sepolia` for the network and `default` or
`publicationFees` for the target. An Amoy publication sandbox can add
`amoy:0x5309ae874fc4eb21adcd63f8b6c3f766cc3b1849:publicationFees`. When Wert is enabled,
a configured `CREDITS_MANAGER_CONTRACT` must be a 20-byte hex EVM address on Polygon or Amoy.

`WERT_SIGN_REQUESTS_PER_MINUTE` is a positive integer, defaulting to 10. It sets the
burst and the number of tokens refilled continuously over each 60-second window.
One verified wallet shares its budget across both route mounts and every approved
network, contract and signing target. The route checks both wallet fields and the
allow-list before spending a token. An exhausted wallet receives 429 before partner
signing or session creation. `Retry-After` is the wait for the next token in the charged
bucket, rounded up to whole seconds with a minimum of one. With the default limit,
a fully depleted bucket earns a token in six seconds. The budget is one for the node:
every `serve` process spends the same bucket in the database, so it survives a restart
and does not grow with the process count. When the database does not answer a spend
within 250 ms, the process applies its own in-memory budget of the same size for that
request.

The Transak card on-ramp (`/v1/transak/widget-url`, `/v1/transak/orders/{id}` and
`PUT /v1/transak/access-token`, under `/shop-api` and `/marketplace-api`) needs
six settings:
- `TRANSAK_API_URL` and `TRANSAK_API_GATEWAY_URL`, over https;
- `TRANSAK_API_KEY` and `TRANSAK_API_SECRET`, plain or as `_FILE`;
- `TRANSAK_REFRESH_ACCESS_TOKEN_AUTH`: the bearer of the forced refresh, at least
  32 bytes;
- `TRANSAK_REFERRER_DOMAIN`: the bare host Transak registered for the partner.

Without them, the routes answer 503 naming them. A partial set fails startup.
Run `catalyst schema migrate` before deploying: it creates
`shop.transak_access_token`, the one access token the replicas share.

The Sites ask whether a node sells MANA by card with an unsigned
`GET /shop-api/v1/transak/orders/availability`, once per tab every 10 minutes,
from the wallets page and the LAND MANA notice. That request expects 503 on an
unconfigured node and 401 on a configured one, before any Transak call. So a
steady trickle of 503s or 401s on `/v1/transak/orders/{id}` in
`dcl_http_requests_total` is that check, not a failure.

**Never configure a node with the Transak partner key marketplace-server is
serving with.** Transak invalidates the previous token on each refresh, and
marketplace-server never refreshes on a 401. The node's first refresh would
leave marketplace-server's Redis token dead, and production Transak with it,
until that token expires (up to 7 days) or someone calls marketplace-server's
`PUT /v1/transak/access-token`. Use separate partner credentials, or set the
six `TRANSAK_*` only at the cutover, once marketplace-server has stopped
serving Transak. No posture or default config sets them, so a node keeps the
unavailable envelope until an operator does. When marketplace-server
refreshes, the node itself recovers: its next 401 refreshes once, at most
once per 30 s.

Index chain pair upgrade: unset, `MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM` and
`MARKETPLACE_INDEX_CHAIN_ID_MATIC` name the pair `ETH_NETWORK` names, on every posture:
1/137 on mainnet, 11155111/80002 on Sepolia. A Sepolia node outside the mirror posture whose
database is bound to 1/137 then fails the catalogue binding check at startup, and its 137-bound
cursors quarantine. Keep that database by setting both variables explicitly to 1 and 137, or
rebind the database to Sepolia and Amoy. `catalyst shop notice-rewind` resolves the same two
variables the same way, from its own `--eth-network` (`ETH_NETWORK`), so a `--since` history is
checked against the chains the server walks.

Collections index upgrade: run `catalyst schema migrate` before deploying the updated index worker.
Step `0063_shop_collections_index` admits the `collections` index in `shop.chain_cursor`. The mirror
posture enables `MARKETPLACE_COLLECTIONS_INDEX_ENABLED`. A Polygon RPC for the node's chain
(`TRADE_RPC_URLS`, else `RPC_ENDPOINT_POLYGON`) lets it walk from block 15,202,000 on mainnet
and 5,763,249 on Amoy. Polygon accounts and creator rankings return HTTP 503
until the collections and sales indexes publish their required history. Polygon accounts also require
a fresh committee fold covering the published sales block. On `GET /v1/accounts`, a disabled or
unpublished committee cursor returns HTTP 503 `committee-index` when Polygon is selected.
An Ethereum-only request skips this check. To warm the walks ahead of the API upgrade,
enable the switches on the index worker and wait for the required publications before rolling out the sales readers.
On a mainnet node with `MARKETPLACE_SALES_INDEX_ENABLED`, `/v1/trendings`, `/v3/catalog/trending`, `/v3/catalog/creators`
and `/v3/catalog/suggested` take their sales signal from the sales index. They return HTTP 503 `sales-index` until both
networks' sales publications are fresh, and whenever either goes stale; `/v3/catalog/suggest` answers without its
collection tiebreak meanwhile. Wait for both publications before enabling the switch on the API. A node with the sales
index off, or on Sepolia, keeps reading these routes from the collections subgraphs, as before.
On a populated ledger, prebuild `collection_event_creatorship_position_idx` with
`CREATE INDEX CONCURRENTLY` before running `catalyst schema migrate`. See the sales-read
index procedure in `DATABASE.md`.
The mainnet mirror posture gives the collections index ownership of both
catalogues by default, and the Sepolia one of Polygon, whose walk follows the
node's Polygon chain; the collections-v1 walk stays Ethereum mainnet's. Apply the [mainnet catalogue cutover runbook](../../DATABASE.md#mainnet-catalogue-cutover)
when upgrading an existing writer. During warming, set
`MARKETPLACE_COLLECTIONS_INDEX_OWNS=` on every writer and align the
readers' ownership settings. Enable `MARKETPLACE_MIRRORS_ENABLED=true`
on the mirror workers. The mirrors skip each network once its index
publishes ownership. With both networks owned, the mainnet posture leaves
the mirrors and `MARKETPLACE_SUBGRAPH_URL` off. It keeps both collections
subgraphs for the lambdas catalogue, which falls back to them while the
collections index refuses a read, and the Polygon one for the Builder's
rarities read. `serve` logs one "mainnet subgraph fallbacks" line naming
any still on and why. An explicit
value wins over these defaults, including an inherited
`MARKETPLACE_MIRRORS_ENABLED=false` or blank URL. The runbook lists the
direct reads that still use the collections subgraph URLs. A start or stop
block override excludes the network from the default ownership list.
Existing database ownership stays in place until hand-back. An existing
Sepolia writer hands Polygon to the Amoy walk at its next restart: its
collections mirror stops writing `matic`, and Polygon catalogue reads return
HTTP 503 until that walk's first publication. Warm the walk on the index
worker first, as above, to shorten that window. Ethereum on Sepolia keeps its
collections mirror and subgraph.
On Ethereum mainnet the same switch walks the 42 collections-v1 contracts over the `TRADE_RPC_URLS`
entry for chain 1 (else `ETH_RPC_URL`), from block 8,828,687. Its first walk is a one-time catch-up:
on an endpoint that takes 10,000 blocks per `eth_getLogs`, it measured 18 passes, about 7,100 RPC
requests and 37 minutes back to back, plus the pause a job adds between passes (see `METRICS.md`).
`CatalystIndexLagging` fires for `collections` on `ethereum` until the cursor catches up.
For the standard two-network cutover, set `MARKETPLACE_COLLECTIONS_INDEX_OWNS=matic,ethereum`
explicitly on every writer. Each network changes ownership on its own first projection commit.
For an Ethereum-only setup, hand back any owned Polygon catalogue with the
writers stopped before restarting them with `MARKETPLACE_COLLECTIONS_INDEX_OWNS=ethereum`.
A Polygon walk left running with that list can publish a fold without projecting
it, making the owned Polygon catalogue refuse even descriptive reads.

On an existing `shop.sale_event` table, migration `0064_shop_sale_accounting` adds the bid-fee
check as `NOT VALID`. After `catalyst schema migrate` commits, validate the historical rows in
a separate transaction. The [sales accounting upgrade instructions](../../DATABASE.md#historical-marketplace-sale-inputs)
give the SQL command.

Trade digest upgrade: run `catalyst schema migrate` before deploying. Step `0069_shop_trade_digest` adds
`shop.trades.trade_digest` and `shop.trade_chain_state.digest_failed_at`, and needs no backfill: the next
trade-events fold settles every V3 trade's digest. Every route that lists, prices or reports the status of
trades (the v3 catalog feeds and prices, orders, bids, the order legs of `/v1/nfts` and `/v1/items`) now answers
the `trade-events-index` envelope until that index is current on both networks: a fold published within the
last 30 minutes (a pass in progress keeps the previous publish). `/v1/trades` keeps serving the stored records once the trades mirror is ready. Expect that while the walk catches up
or rebuilds. The explorer map's grid also waits for it on Ethereum. A node that does not walk the index
(`MARKETPLACE_TRADE_EVENTS_INDEX_ENABLED`, on under the mirror posture) answers the envelope on those routes.

Server cart and escrow removal upgrade: the node no longer serves the credits cart and its checkout
(`/credits/cart*`, `/credits/checkout` and `/credits/checkout/{id}`, `/shop-api/v1/cart*`,
`/shop-api/v1/checkouts*`; the pack purchase at `/credits/credits/checkout` stays), the broker buy
(`/v1/broker/buy`), the escrow reclaim and release (`/v1/escrow/*`), the checkout and grant admin routes
(`/credits/admin/checkouts*`, `/credits/admin/grants/*` and their `/shop-api/admin` paths) or the collections MANA
approval (`/v1/admin/collections/approve-mana`, `/shop-api/admin/broker/approve-mana`), and runs no
`credits-fulfillment` or `credits-escrow-release` job. Escrow leases (`shop.usage_grants`) no longer count as item
ownership anywhere; before, an active lease was added to what a wallet owned. Ownership now comes only from these sources:
profile and outfits deploys check items on chain through the configured RPCs (the content validator's
`OnChainAccess::items`); the explorer backpack takes its on-chain wearables from the nft index, beside base and
third-party wearables as before; `/v1/users/{address}/wearables` and `/emotes` list the nft index and carry no
`status` or `unlockAt`. `LANDILER_ESCROW_ADDRESS`,
`ESCROW_LOCK_DAYS`, `CHECKOUT_MAX_ATTEMPTS`, `CREDITS_MOCK_FULFILLMENT`, `CREDITS_REQUIRE_PURCHASE_INTENT`,
`EXPLORER_ESCROW_GRANTS_ENABLED` and `CONTENT_ESCROW_LEASE_OWNERSHIP_ENABLED` are no longer read; a node that still
sets them starts as before. No schema step runs: `credits.carts`, `credits.cart_items`, `credits.checkouts`,
`credits.fulfillment_outbox`, `shop.escrow_actions` and `shop.usage_grants` stay in place, unread. Before
deploying, check that nothing is in flight there, since nothing settles it afterwards:
`SELECT status, count(*) FROM credits.checkouts WHERE status IN ('fulfilling', 'reversing') GROUP BY 1`,
`SELECT status, count(*) FROM credits.fulfillment_outbox WHERE status <> 'confirmed' GROUP BY 1`,
`SELECT mode, status, count(*) FROM shop.broker_purchases WHERE mode IN ('primary', 'secondary', 'trade') AND status IN ('pending', 'sent', 'bought', 'forwarding') GROUP BY 1, 2`,
`SELECT action, status, count(*) FROM shop.escrow_actions WHERE status IN ('pending', 'sent') OR (status = 'error' AND cardinality(released_tx_hashes) > 0) GROUP BY 1, 2`
(an `error` row with a released transaction is one the old reconciler still sent again, such as a reclaim of an
NFT that may still sit in the escrow) and `SELECT count(*) FROM shop.usage_grants WHERE status = 'active'`. Settle
every row these return with the previous release before upgrading, or account for it (check the NFT's owner on
chain and record the outcome): the new release cannot reclaim, release or refund it.

On-chain bid notices upgrade: run `catalyst schema migrate` before deploying the API. Step `0053_shop_bid_received_producer` admits the `bid_received` producer in `shop.notification_cursor`. Sellers hear of Polygon ERC721BidV2 bids once `MARKETPLACE_SALES_INDEX_ENABLED` and `MARKETPLACE_NFT_INDEX_ENABLED` have published their indexes. The producer seeds its cursor at the published block, so bids indexed before it are not announced. To announce the bids placed since a previous notifier stopped, seed the cursor with `catalyst shop notice-rewind --producer bid_received` (`--since` or `--from-block`) at the first Polygon block that notifier did not cover.

Scene admin upgrade: the release script
`schemas/releases/scene-admin-place-keys.sql` requires a maintenance window. Stop old API
replicas before `catalyst schema migrate`. Then run
`psql -v ON_ERROR_STOP=1 -f schemas/releases/scene-admin-place-keys.sql`
with the administrative role before starting the new binaries. It moves the scene admin grants
of active deployments from the scene entity to its place. An old replica reads and writes
grants by entity id: after the release it refuses every admin, and a grant it writes is lost.
`catalyst serve` refuses startup while a grant of an active deployment has the entity key.
Keep the pre-migration database backup: rollback must restore the matching backup.

This script and `schemas/releases/genesis-scene-ban-keys.sql` (`DATABASE.md` "Scene bans") move
only entity-keyed rows, so no run of them changes the key of a grant or ban that is already on a
parcel. A database that holds Genesis grants or bans on parcel keys
when it takes this upgrade can hold them on a scene's least parcel while the scene's place is
its declared base (`entity_metadata #>> '{v,scene,base}'`); no request of that scene reads such
a row. Such a grant no longer admits its admin, and such a ban no longer refuses its wallet: the
ban stops applying from the first request a new binary serves. After both scripts, before
starting the new binaries, list them, and re-key every `scene_bans` row that was made for the
listed scene before admitting players:

```sql
SELECT 'scene_admins' AS grants_table, d.entity_id, s.least AS keyed_on, s.place, a.admin_address AS wallet
  FROM content.deployments d
 CROSS JOIN LATERAL (SELECT social.scene_base_parcel(d.entity_pointers, NULL) AS least,
                            social.scene_base_parcel(d.entity_pointers, d.entity_metadata #>> '{v,scene,base}') AS place) s
  JOIN social.scene_admins a ON a.place_id = s.least AND a.active
 WHERE d.entity_type = 'scene' AND d.deleter_deployment IS NULL AND s.place <> s.least
UNION ALL
SELECT 'scene_bans', d.entity_id, s.least, s.place, b.banned_address
  FROM content.deployments d
 CROSS JOIN LATERAL (SELECT social.scene_base_parcel(d.entity_pointers, NULL) AS least,
                            social.scene_base_parcel(d.entity_pointers, d.entity_metadata #>> '{v,scene,base}') AS place) s
  JOIN social.scene_bans b ON b.place_id = s.least
 WHERE d.entity_type = 'scene' AND d.deleter_deployment IS NULL AND s.place <> s.least
 ORDER BY 1, 3, 5;
```

A listed row can also be a grant or ban made for an earlier scene whose base was that parcel
and that the place removal cleanup has not ended; the listed scene does not inherit it, so no
script moves these rows. For each row that was made for the listed scene, set its key to the
place:
`UPDATE social.scene_admins SET place_id = '<place>' WHERE place_id = '<keyed_on>' AND admin_address = '<wallet>'`
(`social.scene_bans` and `banned_address` for a ban). The update fails on the primary key when
the wallet already has a row on the place: keep the row with the newer change and delete the other.

Stream key upgrade: `catalyst schema migrate` creates five notification triggers on `worlds.world_scenes`, `worlds.worlds`, `worlds.world_permissions` and `worlds.world_permission_parcels`. Each `CREATE TRIGGER` takes a `SHARE ROW EXCLUSIVE` lock: writes to these four tables wait until the migrate transaction ends; reads continue.

Cast upgrade:

- Redeploy the gateway image with the APIs: the rule that sends the `/comms-gatekeeper/` and `/cast-presenter-service/` paths of the realm hosts (`worlds-content-server`, `realm-provider`, `realm-provider-ea`) to the APIs unprefixed is in the gateway image. Check: `curl -s -o /dev/null -w '%{http_code}\n' https://worlds-content-server.<base domain>/comms-gatekeeper/scene-admin` prints `400` (the gatekeeper refuses the unsigned request); `404` means that the gateway is the old one.
- The first start of the stream key listener (`comms-streaming-key-listener`) checks every active stream key and revokes each key whose scene was deployed again or removed since the key was made. Expect one burst of owner notices after the deploy.
- After the deploy, watch the rate of 5xx answers of `POST /livekit-webhook`: a Cast join guard that fails now answers 5xx, and LiveKit sends the event again.

Durable webhook upgrade: drain old webhook writers before enabling the shared
PostgreSQL admission path. For self-hosted LiveKit, verify the deployed version
and configure `api.enable_psrpc_for_get_list_participants: true` before setting
`LIVEKIT_LIVE_PARTICIPANTS_API_URL` to the exact HTTP API endpoint Catalyst uses.
That application setting is an operator declaration, not a remote configuration
check. Re-establish the capability when the endpoint or server implementation
changes. The checked source contract covers LiveKit 1.13.10 and the development
package 1.13.11. The development launcher configures both sides. A serve with
configured LiveKit credentials and Social writes enabled refuses to start if the declaration is missing or disagrees with its RoomService API
URL. Configure every webhook receiver before restarting it. A provider outage
after startup leaves session replacements retryable.
`ListRooms` cannot establish a room incarnation. A returning participant with a
new SID requires the live reader even when the previous session has left. Do not
remove that check or treat a stored inventory as current to clear a 503. Confirm
the server mode and application declaration on every receiving replica, then
exercise a reconnect against that endpoint. An unknown managed-server capability
remains a deployment blocker.

Pending webhook receipts retain the receiver set selected when admitted. To
recover a stuck handoff, inspect `required_receivers`, `accepted_receivers`,
`retry_at` and incomplete rows in `social.livekit_webhook_effects` for that event.
Restore the missing Social badge or Shop credit receiver's write switch and
connectivity on a recovery replica; complementary replicas may finish different
required receivers. Preserve the event ID and recorded acceptance. Confirm that
the receipt becomes completed and let normal retention cleanup release its
reservation. Disabling an owner after admission does not cancel its obligation.
Do not delete a pending receipt, clear its receiver mask or mark it completed to
recover space. Permanently retiring an owner requires a separately reviewed
policy for its outstanding obligations.

Before the webhook migration, inspect the sizes and estimated rows of
`social.community_voice_chat_users` and
`social.private_voice_chat_participants`. Step `0103` rewrites these tables for
their volatile UUID stamp default while holding an exclusive table lock. Include
the rewrite, WAL and lock wait in the maintenance plan; the schema runner must
preserve existing membership and remain resumable after a failed attempt.

Community place id upgrade: after the new binaries replace every old API replica, run
`psql -v ON_ERROR_STOP=1 -f schemas/releases/community-place-ids-lowercase.sql`
with the administrative role. It merges community place rows whose ids differ only in case
and lowercases the rest, then adds and validates a check that keeps place ids lowercase
(an old replica's mixed-case write fails afterwards). It is safe while the API serves,
holds an exclusive lock on the table for its first run and is safe to run again.
Keep the pre-run database backup: rollback must restore it.

Rental listing status upgrade: run `catalyst schema migrate` before deploying the API. Step `0056_signatures_rental_cancel_reason` adds the nullable `signatures.rentals.cancel_reason`, which the `rentals` index fold, the `rental-listing-status` job and the listing refresh route read and write; existing cancellations keep no reason.

World-admission upgrade: the release script
`schemas/releases/world-scene-ban-keys.sql` requires a maintenance window. Stop old API and
scene-host replicas before `catalyst schema migrate`; the object pass installs the durable queue.
Then run `psql -v ON_ERROR_STOP=1 -f schemas/releases/world-scene-ban-keys.sql`
with the administrative role before starting the new binaries.
Keep the pre-migration database backup: old binaries cannot read stable world ban
keys, so rollback must restore the matching backup. See `DATABASE.md` for the
retention and token-remint behavior.

### Pulse generation ownership

`catalyst pulse` requires `DATABASE_URL` and a deployment audience in
`ARCHIPELAGO_CONTROL_V4_AUDIENCE` or `PULSE_V4_AUDIENCE`, matching serve's audience.
Apply the schema before starting Pulse. Its root process holds a PostgreSQL session
lease and commits a fresh UUID/epoch binding before opening admissions; another Pulse
for that audience cannot acquire the lease concurrently. Database errors fail closed.
The local development launcher waits for the schema-ready API before starting Pulse.

Upgrade Pulse and every Gatekeeper writer together while admissions are stopped;
older binaries do not enforce generation guards and cannot safely share this deployment.
A database restore also requires stopped writers and closed admissions. Start a fresh
Pulse acquisition after restore; a restored generation row alone is never permission
to resume an old process. Existing issued credentials retain their finite validity.
Lease-loss detection cancels local source work; it does not synchronously retract bytes
already delivered or fence statistics publication through SQL on every message.

### Notification email settings

- `NOTIFICATIONS_BROADCAST_HORIZON_DAYS` now defaults to 0: producer broadcasts are kept and listed forever, as upstream. Set it to 90 to keep the previous hide-and-prune behaviour.
- Without `SENDGRID_API_KEY`, a sender, a template or `SENDGRID_API_URL`, notification emails stay pending (expiring after `NOTIFICATION_DELIVERY_MAX_AGE_SECS`) instead of ending skipped. `SENDGRID_EMAIL_FROM` and `SENDGRID_EMAIL_TEMPLATE_ID` are accepted as fallbacks.
- confirm-email runs Turnstile only while `TURNSTILE_SECRET_KEY` is set and the `dapps-turnstile-verification` flag is on (`FF_URL` or a local flag override); the node warns at start when the secret is set and the flag is off.
- set-email and confirm-email refuse the domains of `DISPOSABLE_EMAIL_DOMAINS_URL` and the `dapps-credits-blacklisted-domains` flag variant. Only `NODE_POSTURE=mirror` sets the URL; under island, journey or no posture it is empty and no disposable domain is refused unless the URL is set. A download with fewer than `DISPOSABLE_EMAIL_DOMAINS_MIN` (1000) domains keeps the previous list; lower it for a shorter list of your own.

### Pulse assignment upgrade

Selected room evidence changes both Pulse authority replies and stored assignment
stamps ([decision](../../docs/adr/2026-11-12-pulse-selected-room-evidence.md)).
New gatekeepers refuse old Pulse authority; old closed JSON readers refuse new
stamps. Use a coordinated maintenance window. This repository publishes images;
it does not implement or prove the ingress/orchestrator fence required below.

1. Fence native admission, signaling admission and every island-refresh mount,
   and drain existing signaling/native connections in the shared authority scope.
   `SOCIAL_WRITES_ENABLED=false` leaves admission open, and
   `FLEET_JOBS_ENABLED=false` alone is not this fence.
2. Preserve SQL assignments, revocation floors, cleanup dispatches and receipts.
   Reconcile unfinished cleanup while the matching authorities remain available
   behind the ingress fence, before replacing Pulse's in-memory authority;
   keep admission fenced while any residual credential or cleanup state is
   unresolved. Do not delete rows or infer selected identities from old strings.
3. Stop all incompatible Pulse and gatekeeper/`serve` processes, including
   refresh-serving API replicas. Replace them with one verified commit that supports
   selected identities or recorded matching image digests. Verify no incompatible process remains
   before allowing those roles to share live authority traffic.
4. With public admission still fenced, verify current selected Pulse evidence and
   residual SQL/SFU reconciliation. Old unproven SQL stamps must fail refresh;
   fresh authenticated admission must establish replacement evidence through the
   normal fenced path. Verify that every supported client re-admits after the
   empty 403 response instead of repeatedly refreshing the rejected stamp.
   Reopen only after the operator verifies these conditions.

These are release preconditions, not evidence that a deployment has met them.
After new stamps are written, rollback requires an image that supports selected
identities or a forward fix. Starting an older incompatible reader is unsupported; clearing
assignment or cleanup rows is not a rollback procedure.

### Genesis City satellite images

The satellite publisher watches one authoritative Catalyst's active scene snapshot, including changes synced from other nodes. Run one supervised publisher per map origin. It stores versioned JPEG tiles and replaces the manifest after a complete section is ready. Mount its publication directory **read-only** on each serving Catalyst and set `SATELLITE_MAPS_PUBLISHED_DIR` to that mount. Catalyst overlays published sections on `SATELLITE_MAPS_UPSTREAM_URL` for gradual rollout. The Unity client continues to use its existing KTX2 source.

Build the capture image on an Ubuntu 22.04 Linux builder configured for native Explorer builds and the scene runtime. Both executables must come from the same checkout. The build script honors the configured Cargo output directory. The image includes a software Vulkan driver and can also use an assigned render device. Batches with scenes require a Linux host with Landlock ABI 3 or newer and seccomp. The sidecar applies confinement before compiling the interpreter and reports readiness only after compilation succeeds.

```sh
python3 apps/bevy-explorer/build-satellite-capture.py
docker build -f apps/bevy-explorer/Dockerfile.satellite -t satellite-capture apps/bevy-explorer
export CAPTURE_IMAGE="$(docker image inspect --format '{{.Id}}' satellite-capture)"
```

The Satellite map publisher workflow checks the Linux package on same-repository pull requests that touch the publisher, capture binary, package or fixture, on matching pushes to main and on manual runs. It builds the shipping image and renders the fixture through the publisher's Docker launcher. Check the uploaded logs and tiles for repeatability, viewer attachments, seam updates and missing content before enabling a worker on a shared realm.

Install Python 3.11 or newer and Pillow in the publisher service’s Python environment. Create a dedicated publication directory owned by the service account and readable by the Catalyst account. The supplied unit uses umask 0022 for published JPEGs. The publisher restricts its private staging directory to its own account. Supply an immutable image reference available to its Docker daemon. Keep operator credentials, the Docker socket and the publication directory outside capture containers. The publisher mounts only the job and its output scratch space into each capture. Use the same writable filesystem for the publication directory across restarts, with advisory locking and atomic rename.

Use a dedicated [isolated Docker bridge](https://docs.docker.com/engine/network/port-publishing/#gateway-modes). Only attach the capture containers and read-only reverse proxies for the configured realm and content origins. Configure each proxy with a fixed upstream, allow only the required read paths and reject arbitrary destinations, redirects to other origins and CONNECT. Use network aliases and TLS certificates matching the configured names. The publisher itself must still reach the authoritative node from the host. A regular internal bridge exposes the host gateway. The launcher checks the bridge settings and uses its immutable network ID.

```sh
export CAPTURE_NETWORK=satellite-assets
docker network create --internal --opt com.docker.network.bridge.gateway_mode_ipv4=isolated "$CAPTURE_NETWORK"
# Connect the read-only proxies with their origin aliases before running the publisher.
```

For a native launcher (`--capture`), isolate the process in a network namespace that allows only those two read-only endpoints. Deny host services, metadata, link-local addresses and other private or public destinations. The native launcher is for trusted operators who supply this confinement. The renderer rejects scene file URLs missing from the deployed content map in either mode.

```sh
umask 022
python3 tooling/satellite-map-publisher.py --root "$MAP_DIRECTORY" \
  --realm "$REALM_ORIGIN" --content-server "$CONTENT_URL" \
  --capture-image "$CAPTURE_IMAGE" --capture-network "$CAPTURE_NETWORK" --section 3,3 once
```

Check `/satellite-maps/manifest.json` through the public gateway and decode a JPEG at each zoom level of the canary section. Start the watcher for that same section before deploying the test change.

```sh
python3 tooling/satellite-map-publisher.py --root "$MAP_DIRECTORY" \
  --realm "$REALM_ORIGIN" --content-server "$CONTENT_URL" \
  --capture-image "$CAPTURE_IMAGE" --capture-network "$CAPTURE_NETWORK" --section 3,3 watch
```

Deploy a visible change in section (3,3) and verify that its new version reaches both an already-open map and a fresh map. Stop this canary watcher before enabling the full-map service. The worker reads active scenes again before switching the manifest. A superseded or unavailable snapshot keeps the previous version visible. A deployment that reaches the authority after that read is picked up on a later pass. Catalyst can cache the active scene list for up to five seconds.

The worker reuses completed batches whose scene and terrain inputs still match after an interruption or a superseding deployment. A host JPEG encoder upgrade rebuilds only the coarser levels. Landscape, pipeline and readback failures stop publication.

An outright capture failure leaves the current section in place. Check the worker logs and the affected section's `.publisher/staging/<section>/retry-<batch>` file for the next attempt. This retry schedule survives an interrupted pass. The 120-second wait for scene models and NPCs begins after the scene ticks finish. Assets still pending then can be omitted from a degraded batch. The 240-second watchdog still applies to stalled tile production.

An individual scene or asset failure is logged and the worker renders the geometry that loaded. The renderer signals missing geometry with `8/.degraded` in its output directory. The publisher serves a distinct version and retries each affected batch after five minutes, doubling the delay up to six hours. Restarting preserves the delay. Changed batch inputs trigger immediate capture. Restore access to the missing content and check that the next successful retry publishes the complete section without a new deployment.

Each retired version remains available for at least 24 hours after the section switches, including a rollback. The publisher removes expired versions and their receipts on later passes. The current version and any held rollback stay available. Size the volume for a day of changes alongside the active map and staging space.

For unattended updates on Linux, put the checkout at `/opt/dcl-one` and install the user unit under the service account. Set `MAP_DIRECTORY`, `REALM_ORIGIN`, `CONTENT_URL`, the isolated `CAPTURE_NETWORK` and the digest-pinned `CAPTURE_IMAGE` in `~/.config/dcl-one/satellite-map.env`, one `NAME=value` per line. For rootless Docker, also set `DOCKER_HOST` to the service account’s Docker socket URI. Pull the pinned capture image before starting the unit. Run these commands from the checkout.

```sh
install -Dm644 tooling/satellite-map-publisher.service ~/.config/systemd/user/satellite-map-publisher.service
systemctl --user daemon-reload
systemctl --user enable --now satellite-map-publisher.service
systemctl --user status satellite-map-publisher.service
```

On an unattended host, run `loginctl enable-linger "$SERVICE_ACCOUNT"` as an administrator so its user manager starts at boot. The unit runs `watch` across all sections and waits 60 seconds between passes. Set `--interval` when invoking the publisher directly to choose another interval. To serve a previous retained capture, run `python3 tooling/satellite-map-publisher.py --root "$MAP_DIRECTORY" rollback 3,3 "$OLD_VERSION"`. Run `resume 3,3` on that root to follow deployments again.
