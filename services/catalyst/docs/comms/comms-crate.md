# catalyst-comms: as-built boundaries

`services/catalyst/comms` (`catalyst-comms`, layer 8) owns comms and multiplayer.
The ownership boundary is the [root AGENTS.md "Ownership → comms" bullet](../../../../AGENTS.md#ownership);
this file adds modules, interfaces and channel contracts. Decisions, findings and acceptance evidence live in the task report; use the [record workflow](README.md).

For the C# responsibility map and Rust ownership/threading migration instructions, read the
[Pulse to Rust migration guide](pulse-rust-migration.md). Its proposed worker structure is
separate from the current runtime described here.

## Architectural constraints

- One crate, not four, evolved in place from the moved dcl-one modules.
- Client-facing contracts (HTTP paths, room names, client wire protocol) stay compatible; NATS subjects are internal and change with both ends in one commit.
- Services talk over core NATS, at most once; it was kept over gRPC, Zenoh and Postgres NOTIFY because it alone covers per-key events, snapshots, fan-out and request/reply.
- The gatekeeper runs inside the primary `catalyst serve`; only the primary serves `/ws`. Pulse runs as `catalyst pulse`. The community chat message router runs as its own binary, `catalyst-message-router` (crate `services/catalyst/message-router`), outside `catalyst`, so a libwebrtc fault cannot stop `serve`.
- The shared vocabulary lives in comms; ban status has one answer, comms moderation; the MLS delivery service stays in social.
- Friends' and community co-members' online status comes from Pulse's islands snapshot united with World presence: room joins and leaves applied on every replica as they arrive, corrected by each replica's complete LiveKit reads ([ADR](../../../../docs/adr/2026-11-21-world-presence-counts-as-online.md)). LiveKit supplies room occupancy; after a complete read finds listed rooms no LiveKit node answers for, the gatekeeper re-homes them ([ADR](../../../../docs/adr/2026-12-09-rehome-orphaned-livekit-rooms.md)). [World player admission](../../../../docs/adr/2026-12-03-world-player-capacity.md) also accounts for outstanding player tokens in PostgreSQL. Pulse is the target occupancy authority.
- Pulse retains unfinished takeover work in memory; gatekeeper alone applies LiveKit cleanup, confirms completion and mints under the authoritative token floor.
- Pulse and the native Bevy client use one pinned, patched ENet source in `library/vendor/rusty_enet`. Each keeps its own transport driver; channel 1 explicitly bypasses local sender throttling while retaining sequenced-unreliable semantics. Pulse implements the opt-in 8192 payload/65536 charged queued bytes/256 command native receive boundary, with typed terminal early reason 16 and exact release; shared Explorer defaults/outgoing limits remain. Ordinary/connected event adapters preserve session ownership. No service/process/channel is added. Check current acceptance evidence in the task report before making runtime claims.
- Public Pulse V4 and Archipelago native/negotiated V4 authentication are separate proposed capabilities, deferred pending a separate user verdict. Ordinary signed `/ws` and its configured ownership remain supported. Profile announcements require nonnegative, strictly increasing versions but do not consume the teleport/emote budget; emote IDs follow the baseline without a separate 512-character cap.
- Scene hosting splits into the multiplayer controller and one engine pod per scene; Hammurabi is deprecated and never a source. See § Scene host and the [pod-per-scene ADR](../../../../docs/adr/2026-11-28-multiplayer-pod-per-scene.md).

## Target crate

| Module | Runs in | Owns |
|---|---|---|
| `pulse` | `catalyst pulse` | avatar sync over ENet UDP (default `:9000`) and WebTransport (`:7743`); islands (`cluster`); the dormant [application relay implementation](../../comms/src/pulse/application_relay/README.md); ban snapshots (`bans`, ETag poll of `GET /bans`); remote flags and per-IP admission (`flags`) |
| `archipelago` | primary `serve` | `/ws`, authenticated observations, socket registrations and enforcement room assignments |
| `stats` | every `serve` | complete read-only Pulse statistics snapshots, HTTP projections, `CommsCore` and archive views; uncached enrichment through the existing content pool |
| `population` | every `serve` | the one in-process view of who is online and where, built from the statistics reader's snapshots: indexes by wallet, realm and parcel, realm classification, Fresh, Stale and Unavailable states |
| `gatekeeper::admission` | `serve` | scene, server-scene, world (`world_mint`) and island tokens; the Pulse room authority (`relay_authority`) |
| `gatekeeper::admission::avatar_policy` | `serve` | Live World policy and session-bound password proof for Pulse avatar admission through the moderator-authenticated `/comms-gatekeeper/internal/pulse/avatar-admission/v1` route |
| `gatekeeper::message_router` | `serve` | the message router's join token, `POST /internal/message-router/token/v1` |
| `gatekeeper::moderation`, `removal`, `removed_places` | `serve` | bans, warnings, scene admins, durable ban kicks, disabled-place cleanup (reading Explore's removal feed by shared SQL, `DATABASE.md` "Place removal feed"), moderation policy for metadata projection |
| `gatekeeper::room_metadata` | every `serve` | SQL presenter authority scoped to room SID, logical World lobby moderation delivery facts with one-time bootstrap and removal sealing, manual-edit/session guards, full owned-field metadata projection and recurring readback; successor adoption requires an authenticated RM/exact ACTIVE PA plus projection/session SQL guards, never stored inventory alone; the existing pool and short cooperative SQL claims, no SQL transaction across provider calls. Cast commands query membership through `cast_presenter::bot::Rooms` for the SID in cast-bot's private `ready` message. See `DATABASE.md` "Room presenter authority and projection workload" |
| `gatekeeper::voice`, `streaming`, `streaming_jobs`, `streaming::cast` | `serve` | private and community voice; stream access, LiveKit Ingress, streaming expiry; Cast 2.0 (`/cast/*`): stream links, streamer, watcher and presentation-bot tokens over the same stream credential, durable presenters projected into the scene room's metadata. Unlike the pinned comms-gatekeeper, a stream key is revoked once the wallet that generated it would no longer be given it (scene admin removed, platform ban, world permission or ownership lost): publisher tokens check it, and the key job checks every active key. The same checks, and `GET /scene-stream-access`, revoke a key once the scene of its room is redeployed or gone, where the pinned comms-gatekeeper answers that key and publishes into the old room until the next stream link. The `streaming` flag follows LiveKit's ingress state where the pinned comms-gatekeeper applies `ingress_started` and `ingress_ended` in arrival order: the streaming job raises and lowers it, an `ingress_ended` is ignored while the ingress is live, and a stream link asks before it replaces an idle credential |
| `cast_presenter` | the primary `serve`, one `cast-bot` process per session | Cast presentations at `/cast-presenter-service/presentations`: PDF slides rendered in `serve` and published into the scene room by a `cast-bot` process (`services/catalyst/cast-bot`, the only LiveKit participant code outside the Explorer), commands from the room's presenters over the data channel, sessions in memory |
| `gatekeeper::reports` | `serve` | the player report intake at `/report-user` (`/api/reports/players/presign`, the evidence `PUT`s, `/api/reports/players`); the moderator token reads `/api/reports` |
| `gatekeeper::webhook`, `events` | every `serve` | the LiveKit webhook with PostgreSQL event/session authority, conditional voice SQL and durable effect/handoff recovery, including fleet-disabled replicas; a typed `RoomEvent` to `RoomEventSink` and `RoomEventStore`, with canonical room events published on `comms.room_events.v1`. SQL locks end before provider calls; already admitted calls retain their external uncertainty. See `DATABASE.md` “LiveKit webhook authority and recovery workload” |
| `gatekeeper::bus` | `serve` | `serve`'s one NATS link |
| `presence`, `topology` | every `serve` | `/live-data`, `/wallet/{w}/connected-world`, capacity counts from LiveKit occupancy; social online from Pulse's topology united with World join/leave events and LiveKit reads |
| `protocol` | all | Pulse proto, legacy archipelago, `bus`, `room_authority`: the only module the services share |
| `rooms`, `world_identity`, `access`, `limits` (from `shared`), `worlds_envelope`, `writes`, `signed_fetch`, `deny_list` | library | the vocabulary worlds and social use |
| `catalyst-message-router` (its own crate) | `catalyst-message-router` | community chat: a LiveKit participant on the private messages room that relays a member's message to the community's members (§ Message router) |

Outside: access, room resolution and storage (worlds); privacy, friendships, roles, notification
records and `/mls/*` (social); the scene runtime; LiveKit. Dropped: the relay to Decentraland's
Pulse (a mirror advertises Decentraland's Pulse in `/about`),
the player report routes under the gatekeeper's own mount (the intake is the
`/report-user` area), `POST /auth/challenge`, `/auth/livekit-token` and
`/heartbeat`. Room recovery uses `cluster_change`, `cluster_lookup` and
`takeover_completed`; hints do not own unfinished work.

## Interfaces

| Comms needs | Implemented by | For |
|---|---|---|
| `interfaces::AccessPolicy` | `worlds::policy::Policy` | may this wallet enter this world, scene or parcel |
| `interfaces::SceneIdentity` | `worlds::rooms::SceneResolver` | a world's active scene and the resolved room; room names are `comms::rooms` |
| `interfaces::SocialDirectory` | `social::comms_directory::Directory` | privacy, friendships, community roles; notices inserted on the caller's transaction |
| `interfaces::LoginRecorder` | `social::communities::referral::Referral` (one instance, built by `serve` and shared with social) | a login for each completed `/ws` challenge handshake, recorded on a bounded spawned task with retries, ended at shutdown by the job `archipelago-login-credits`; never delays or fails the handshake. `serve` hands in `interfaces::NoLoginRecorder` while social writes are off. `/ws` runs on the primary `serve` only ([ADR](../../../../docs/adr/2026-11-23-referral-logins-from-comms-handshake.md)) |
| `interfaces::NameOwnerReader` | root `serve_adapters::ShopNameOwners` over shop `MarketplaceState::name_owner` | name ownership for Admin Toolkit targets |
| `gatekeeper::events::RoomEventSink` | `worlds::core::CoreState` | worlds' join/leave access log |
| `gatekeeper::events::RoomEventStore` | `social::badges::presence::EventSink`, root `serve_adapters::CreditsRoomEvents` | verified joins and leaves, with the initially enabled receiver set and per-owner acceptance retained across replicas; only admitted owners receive the fact, and missing required owners keep delivery retryable (503) |
| `presence::Presence::session_observed_at` | root `serve` passes it to the Shop seasonal goal worker | fresh, complete roster evidence of a specific room, wallet and participant session |
| `interfaces::PulseGeneration` | root `pulse_generation`, using `jobs::Leases` | immutable committed audience/epoch/source UUID and local lease-loss cancellation; no assignment persistence |

The opt-in `PULSE_AVATAR_ADMISSION_URL` uses the existing moderator bearer. It must point at the same deployment's Gatekeeper with the avatar admission route. Pulse withholds World avatar placement and observation until the decision, and clears both on denial or expiry. It classifies `main`, the configured `REALM_NAME`, and the developer preview prefix locally. The Worlds catalogue reserves those names. Unknown or ambiguous World labels remain ineligible. A client must supply a destination in its initial state or teleport before receiving World avatars. The legacy client packet format stays unchanged. This is independent of the application relay's room leases.

| Comms offers | Consumers |
|---|---|
| `CommsState::revoke(RoomRevocation)`, the one revocation entry point | worlds permission edits |
| `CommsState::live_participants`, as Explore's `places::live::Participants` through root `serve_adapters::CommsParticipants`: reads only rooms one shared `ListRooms` (kept 3 s, a failure too) lists, whatever count it reports, and is unknown when that listing or a listed room's read fails. A room created after a listing reads empty for up to about 33 s (the 3 s listing plus Explore's 30 s cache) | explore live counts |
| `admission::handlers::participants`, the room read of `GET /scene-participants` | the presence archive (`src/presence/sources.rs`) |
| ban status, presence, voice rooms | worlds policy and publish; social, `/worlds/status`; social call signalling |
| signed `POST /get-server-scene-adapter`, `GET /scene-participants` | scene hosts |
| signed `GET /v1/scene-rooms?occupied=true` and `GET /v1/scene-rooms/{realm}/{sceneId}`, strict ([gatekeeper-scene-rooms.md](gatekeeper-scene-rooms.md)) | the `multiplayer` controller |

Known gap: `handlers::participants` (the presence archive and `GET /scene-participants`) does not
ask `ListRooms` first, so a read of a room no node hosts still waits about 3 s for LiveKit's 503,
and it answers that failure as an empty room.

## Placement

World-scene place identity belongs to `explore::places::scene_identity`
. Worlds invokes it in each deployment transaction under the world
row lock. The shared `explore.world_scene_place` row binds a stable UUID to the
current deployment; storage resolution and scene discovery read that binding.
World aggregate discovery, upstream catalogue IDs, Genesis storage scopes and
comms room-name contracts remain unchanged. The periodic catalogue job refreshes
metadata; it does not own identity lifecycle.

Scene admin grants (`social.scene_admins`) use the same place: the world scene's
UUID, or the base parcel of a Genesis scene (`ActiveDeployment::place_key`). A
redeploy of the same place keeps the admins, their stream key access and their
presenter control. A scene on a different place starts without them.

Streaming notices retain one normalized recipient snapshot: owner, applicable
LAND/World permission holders and explicit scene admins. Explore captures the
Genesis admins, and each World scene admin with its granter, in the catalogue
removal event before a pre-maintenance re-grant can overwrite grant timing or
granter; World admins are told only after their saved granter's authority is
checked; fallback enrichment reads retained grants after safety
cleanup commits. External lookup outages leave notification resolution pending.
Each accepted recipient has a durable cursor so bounded retries resume without
starving later wallets. Credential issuance
saves the bound `admin_place_key`; Explore freezes exact active/retiring world
keys into removal events before delayed catalogue cleanup. Scene insertion
clears catalogue evidence, while queued events and their recipients stay fixed.
Historical feed seeding performs cleanup without notifying old removals.
Explore's identity trigger retains displaced exact bindings in
`explore.world_scene_binding` (`world_name`, `entity_id`, `identity`) without
Social writes or row locks. Comms reads that evidence after a failed legacy
binding lookup, even if the scene retires before retry. Saved exact
credential/context keys take precedence. Original place context is captured
before binding recovery and checkpointed before further fallible deferred work;
a saved snapshot survives catalogue deletion and is never replaced by live data.
SQL failures and timeouts remain pending. A successful missing or ambiguous
canonical World binding instead records an unresolvable state and completes
for independently established owner/permission holders and preserved recipients,
skipping local-admin enrichment. No admin authority is inferred from overlapping
parcels.

A stream key is checked again at once when PostgreSQL announces a deployment
or a change of a world's scenes, owner, grants or access setting. Root
`serve_authority` owns the per-serve subscription and queues bounded hints;
the leased Comms worker still owns key effects. The same callback wakes Worlds'
mandatory host authority loop. Single-slot pools use periodic recovery alone
(`DATABASE.md`, "Stream key notifications").

`comms = 8` in `docs/module-layers.toml` (above explore, below worlds, social and shop), enforced by
the repository structure checks. Comms links no Explore code: it reads Explore's tables by shared SQL and the root adapts its participants to Explore. Higher crates implement comms' traits, keeping V8 and worlds out of comms builds.

## Deployment generation ownership

The root `pulse_generation` module owns one existing `jobs::Leases` PostgreSQL
session lease per deployment audience. The lease is taken in `JOB_LEASE_NAMESPACE`
(default `catalyst`), which `catalyst pulse` reads from its environment with
`JOB_LEASE_KEEPALIVE_MS` and `JOB_LEASE_POLL_MS`. Two Pulse processes exclude
each other only under the same namespace: changing it stops every Pulse process
of the deployment before one starts under the new value, and the epoch row alone
orders two that overlap. On that exact held session it allocates from
`social.archipelago_v4_connection_epoch` and commits a fresh UUID/epoch binding in
`social.pulse_authority_generation` before starting Pulse. The row contains only
`deployment_audience`, `epoch`, `source_incarnation` and a naive UTC `updated_at`;
root alone writes it. Pulse receives `interfaces::PulseGeneration`, retains its
assignments and unfinished work in memory and imports no Gatekeeper implementation.
Gatekeeper reads the binding through its existing pool. The metadata is local
authority, outside catalogue mirrors and content snapshots.

A successor row commit is the logical authority cutover. The current row remains
valid until that commit; session keepalive does not periodically update it.
Gatekeeper takes a generation share lock before wallet safety and realm locks for
selected mutations and credential authorization. Unregistered source UUIDs allocate
no selected-state slots. Mint and final socket delivery are separate fresh,
exact-stamp, single-use permissions, each bounded by its original two-second deadline
including pool checkout. A stale source cannot renew that deadline after cutover.
Already issued credentials and accepted transport bytes keep their existing finite
validity. Local lease-loss detection cancels source work; it does not synchronously
stop every physical byte or SQL-fence statistics/topology publication per message.

The configured HTTP room authority requires `X-Pulse-Authority-Source`, a canonical
UUID from the client's immutable root capability. The dedicated-key HMAC preimage
is method, exact path, timestamp, nonce, source UUID and body hash, separated by
newlines. Missing, unregistered or stale sources fail closed before policy evaluation;
a final generation share lock after policy guards lease issuance and renewal.
Nonce replay protection and the original two-second room-lease lifetime remain.
The bound HTTP client refuses cached admission and late responses after local loss.
The endpoint is mounted when configured; the application relay's production client
activation remains absent. Public native packets and protobuf shapes are unchanged.

`catalyst pulse` requires `DATABASE_URL` and an explicit audience matching serve's
`ARCHIPELAGO_CONTROL_V4_AUDIENCE`; Pulse also accepts `PULSE_V4_AUDIENCE`, with
conflicting values rejected. Apply the schema first. The dev launcher supplies the
same local database/audience and waits for the schema-ready API. Stop admissions
and upgrade all incompatible writers together: older binaries lack generation guards.
Restore with writers stopped and admissions closed, then acquire a fresh UUID/epoch
before reopening; restored metadata alone does not authorize an old capability.
This is a deployment requirement, not an automated restore orchestrator. See the
[generation fencing decision](../../../../docs/adr/2026-11-16-pulse-generation-fencing.md).
Runtime admission under complete generation churn and rollout readiness remain
unverified pending acceptance evidence.

On SIGTERM or SIGINT, `catalyst pulse` sends one ENet disconnect with reason
`Graceful` (1) to each connected ENet peer, including peers still authenticating.
If the datagram is lost or the process is killed, the client detects the loss
on its own timer. While Pulse is running, it sets both ENet timeout bounds to
five seconds on each connection. ENet measures outstanding reliable traffic,
including pings, when deciding that a peer is unreachable.

## Services and how they talk

| Link | Channel |
|---|---|
| connector ↔ gatekeeper | calls inside the primary `serve` (`CommsState::announce_session`, `IslandSockets`); `peer.*.connect`, `peer.*.disconnect`, `engine.peer.*.island_changed` are retired |
| Pulse ↔ `serve` | core NATS, § Bus messages |
| Pulse → gatekeeper | `GET /bans` (moderator bearer, ETag); configured `POST /internal/pulse/room-authority/v1` with dedicated HMAC key and authenticated source UUID; relay client activation remains dormant |
| message router → gatekeeper | `POST /internal/message-router/token/v1` with the dedicated HMAC key `MESSAGE_ROUTER_KEY`, at start and on every reconnect |
| message router → social tables | shared SQL reads of `social.communities` and `social.community_members` on its own pool (`DATABASE.md` "Message router workload") |
| Explorer ↔ message router | data packets on the private messages room, topic `community:<id>` |
| gatekeeper → every `serve`, multiplayer controller | `RoomEvent` on `comms.room_events.v1`: each replica applies World joins and leaves to its social online view; the controller starts and stops scene pods |
| multiplayer controller → gatekeeper | signed `POST /get-server-scene-adapter`, `GET /v1/scene-rooms?occupied=true` and `GET /v1/scene-rooms/{realm}/{sceneId}` (public routes; the last two not merged yet) |
| multiplayer controller → cluster API | get, list, create, patch and delete scene pods in the scenes namespace |
| scene pod supervisor → multiplayer controller | `POST /internal/multiplayer/v1/credentials`: room adapter, storage and credits delegations and Pulse grant for the pod's own scene, authenticated by pod identity |
| scene pod supervisor ↔ engine | stdin/stdout JSON lines over two FIFOs (`add-scene`, delegation and Pulse grant renewals, `@bevy-ctl` events, `@scene-log` and `@scene-stats` lines) |
| scene pod supervisor → telemetry collector | OTLP logs and metrics; the collector labels records from the sending pod's identity |
| insights service → telemetry store | read-only queries |

`/ws` limits : `WS_MAX_SOCKETS` (default 3,000, sized by the 10 ms-per-socket
re-announce sweep's 30 s cadence), beyond it 503 with `Retry-After: 5`; sockets that have not
completed the handshake hold at most `WS_MAX_PENDING_HANDSHAKES` of it (default a quarter).
A full pending share makes room for an otherwise admissible socket by closing the oldest
pending handshake without a close frame, as at the handshake deadline. The Bevy Explorer
treats an eviction or an HTTP 429 or 503 on upgrade as transient. It reconnects after 1, 2, 4,
then 5 s and ignores `Retry-After` on `/ws`.
`comms_ws_pending_evictions_total` counts evictions (a steady rate under normal load means the
share is too small for the join rate) and `comms_ws_pending_handshakes` the sockets in the
handshake. Each client source, counted like the per-source socket cap, holds at most
`WS_MAX_PENDING_HANDSHAKES_PER_IP` pending handshakes (default 8, 0 unlimited), beyond that 429;
a socket must send its challenge request within `CHALLENGE_REQUEST_TIMEOUT` (default 10 s) of opening and its signed challenge
within `HANDSHAKE_TIMEOUT` (default 60 s, as the pinned upstream ws-connector) of the challenge;
`WS_MAX_SOCKETS_PER_IP` (default 64, 0 unlimited) limits sockets per attributable client
source (IPv4 address or IPv6 /64), with 429 beyond the limit. Catalyst uses a valid `X-Real-IP`
from a proxy in `HTTP_TRUSTED_PROXY_CIDRS` or the address of an unlisted public TCP peer.
Both per-source limits skip upgrades without an attributable address. With
`WS_MAX_SOCKETS_PER_IP` enabled, the first such upgrade logs a warning and each increments
`comms_ws_unattributed_upgrades_total` (registered at 0, exported with the other `comms_`
series on `SERVE_METRICS_BIND`). Positions coalesce for ownership control to
one per 500 ms. Statistical observations retain every decoded position. A flooding socket
closes with 1008. Assignment mailboxes, validation and the physical writer share one
64-item output budget. Accepted assignments retain arrival order. Exhaustion rejects new
mailbox assignments, and `kicked` has a separate terminal slot. Full for 10 s closes
with 1013, including when accepted mailbox work cannot advance during handler stalls,
not only when the wire is slow. Direct output waiting for credit advances accepted mailbox
work into the writer without taking another credit. Rejected assignments remain eligible
for the short reconciliation rounds even after older accepted assignments flush.
`/stats/health` appends `feed_assignment_full`, counting rejected mailbox assignments;
`feed_assignment_coalesced` remains zero for response compatibility.
Undecodable frames close with 1007; restart closes every socket with 1012.

**Connector capacity.** All connector mounts share the primary's socket budget.
API replicas add read capacity for statistics. The pinned
[standalone Archipelago connector](https://github.com/decentraland/archipelago-workers/blob/47d92d5621862a38e7fb35a733b668880a9e5375/ws-connector/src/controllers/handlers/ws-handler.ts#L43-L60)
supports distributing sockets across replicas and has no equivalent socket admission
caps. Catalyst bounds total socket use and the share each attributable client source
can hold. Attributed players behind a shared NAT count against the same per-source
limits and can receive 429 with `Retry-After: 5` while the primary still has free slots.

Peak-load sizing remains open in [#1543](https://github.com/decentraland/dcl-one/issues/1543).
Size the limits using a mounted primary behind the deployment's gateway. Verify that the
gateway is in `HTTP_TRUSTED_PROXY_CIDRS` and supplies each client's `X-Real-IP`. With
`WS_MAX_SOCKETS_PER_IP` enabled, confirm `comms_ws_unattributed_upgrades_total` stays flat
during the run. Cover the expected peak of connected clients and bursts of joins and
reconnects, including clients behind a shared NAT. Record the active socket count,
handshake success and latency, upgrade 429 and 503 responses, and pending-handshake evictions.

**Deployment.**
- One primary is a release gate. Every API replica sets `FLEET_JOBS_ENABLED=false` (default true). Only the primary serves the Archipelago connector WebSockets. Every serve supplies read-only statistics, about and realms from its retained complete snapshot. Stop the primary before its successor starts. With `CONNECTOR_ROLE_LEASED=true` the primary admits the sockets and runs the island subscriber only while it holds the `comms-connector-primary` lease: on a lost lease session it closes them with 1012, answers 503 to upgrades and admits again with the lease back ([ADR](../../../../docs/adr/2026-12-11-connector-role-lease.md)). The setting adds no second candidate.
- Every serving replica can hold the SQL-only `comms-webhook-compaction` lease. Each candidate needs a session-affine PostgreSQL connection in the shared lease namespace. With leases disabled, each replica compacts locally. Webhook budget sampling and effect recovery run on each replica.
- An API replica with `FLEET_JOBS_STANDBY=true` contends for every fleet job lease, the four below included, and stays out of the connector role: it serves no connector WebSocket and runs no island subscriber ([ADR](../../../../docs/adr/2026-12-11-fleet-jobs-standby.md)).
- An API replica with `COMMS_CLEANUP_STANDBY=true` also contends for four media cleanup leases: `comms-livekit-ban-removal`, `comms-streaming-cleanup`, `comms-place-removal` (the durable place-removal feed), and `comms-voice-expiration`. Every media-cleanup candidate uses `JOB_LEASES_ENABLED=true`, the same database and `JOB_LEASE_NAMESPACE`, a direct or session-pooled PostgreSQL connection, the same `NATS_URL` and `ARCHIPELAGO_CONTROL_V4_AUDIENCE`, and credentials for the same LiveKit API. These jobs can run on any eligible instance while the connector is healthy. Each process continues to sweep its own sockets.
- The primary, or a fleet-jobs standby that holds the lease, runs World access reconciliation under `comms-room-maintenance` every minute. Each LiveKit-configured replica runs `comms-room-inventory` and `comms-room-metadata`. A schema-compatible primary that bundles room and place work can acquire `comms-place-maintenance` during an upgrade or rollback while a standby holds `comms-place-removal`. If both drain the same event, its row lock and cleanup checkpoint protect the revocations. Social deduplicates each recipient's notice and email delivery by event, and each cursor update checks the last delivered position.
- The lease poll defaults to 15 seconds plus jitter. An interrupted ban-removal claim can last 60 seconds and a stream cleanup claim five minutes. Unknown island removal dispatches retain their admission barrier. Voice expiry can discover surviving SQL rows. A process lost after deleting those rows can leave a LiveKit room without a pending teardown.
- The gateway's subdomain-prefix mapping sends `archipelago-ea-stats.<domain>` to `/archipelago-ea-stats/*` and `archipelago-ea-ws-connector.<domain>` to `/archipelago-ea-ws-connector/*`. Route both connector hosts and WebSockets to the primary. Additional host aliases require explicit proxy mappings. The complete standalone mounts sit outside shared path normalization and CORS; root content `/status` remains unchanged. Existing `/ws` and `/archipelago-ea-stats/ws` entrypoints remain, with `/archipelago-ea-ws-connector/ws` available at the connector mount. No public Pulse listener is added. Shared-root `/stats/*` aliases, including `/stats/health`, remain available at the root and are excluded from the standalone Stats mount. Optional WebSocket subprotocol names are echoed in offered order; they never select authentication or enable extended control fields.
- Key separation: only the gatekeeper holds the LiveKit secret (the message router asks it for a token); the dormant relay implementation requires a room-authority answer and has no production activation; the multiplayer controller holds the authoritative key and no LiveKit secret; scene pods hold no key, only their pod identity token in the supervisor container.
- Configured legacy ownership uses `ARCHIPELAGO_CONTROL_V4_AUDIENCE`. Pulse accepts that audience or `PULSE_V4_AUDIENCE` for its shared NATS control-position bridge; conflicting values fail startup. Neither setting enables public V4 authentication.
- `DENY_LIST_URL` (or upstream's name `DENYLIST_JSON_URL`) is required in production; `NODE_POSTURE=mirror` defaults it to `https://config.decentraland.org/denylist.json`. Unset, the node warns at start and runs with the list off.
- `BAN_SWEEP_INTERVAL_MS` (CLI `--ban-sweep-interval-ms`, default 30,000 ms) schedules connected-wallet ban checks after the first interval and on subsequent timer ticks. A tick during an unfinished pass is skipped; passes never overlap and skipped ticks do not accumulate. Checks retain a maximum concurrency of 20. Numeric prefixes are accepted, fractional milliseconds are truncated, and values below 1 or above 2,147,483,647 become 1 ms; an empty or nonnumeric value fails startup. Shutdown stops new passes while the current pass remains owned by the existing job shutdown deadline.
- `JOBS_FIRST_PASS_NOW=true` also bypasses the ban sweep's initial delay for development/test startup; subsequent ticks retain the configured cadence.
- `PULSE_FLAGS_URL` (HTTPS or numeric-loopback HTTP, polled every 60 s) may set only the four `PULSE_IP_LIMITER_*` values (`ENABLED` false, `MAX_CONCURRENCY` 10, `SCENE_LISTENER_MAX_CONCURRENCY` 2, `WHITELIST` empty by default).

## Message router

`catalyst-message-router` ports Decentraland's `comms-message-sfu` (revision
d38ccd0885ad23028604e9a9fcc788cdfcbb81fe). It joins the private messages room
(`PRIVATE_MESSAGES_ROOM_ID`, default `private-messages`) as
`<MESSAGE_ROUTER_IDENTITY_PREFIX>-<MESSAGE_ROUTER_REPLICA>`. The Explorer
(`rendering/bevy-explorer/source/crates/comms/src/community_chat.rs`) sends community chat to
`message-router-dev-0`, or `message-router-prd-0` when its base domain is decentraland.org,
and trusts the stamped author only from that identity. `serve` refuses to start with
`MESSAGE_ROUTER_KEY` and no `MESSAGE_ROUTER_IDENTITY_PREFIX`; the replica defaults to 0, the
one the Explorer addresses.

For each data packet: no sender, its own packets and no topic are dropped; more than
`MESSAGE_ROUTER_MAX_PACKET_SIZE_BYTES` (8192) counts `rejected_oversized`; a sender past its
token bucket (`shared::limits::RateLimiter`, `MESSAGE_ROUTER_RATE_LIMIT_MAX_TOKENS` 10,
`_REFILL_PER_SECOND` 5) counts `rate_limited`. At most `MESSAGE_ROUTER_DB_MAX_CONNECTIONS`
packets are routed at once; the event loop never waits for a slot, and a packet that finds every
slot taken counts `overloaded`. The rfc4 `Packet` must be a `chat` or `chat_reaction` on topic
`community:<uuid>`, the room connected and the sender a member (one read answers membership
and recipients); it goes, with `Chat.forwarded_from` (or `ChatReaction.address`) set to the
sender, to the other members of the community, if active and not suspended, on
`community:<id>`, reliable, 100 destination identities per publish. A publish that fails or
does not answer within 5 s is logged and counted in `message_batch_failures_total{reason}`
(`error`, `timeout`), and the rest still go; the packet counts `delivered` only when at least
one batch was published. Anything else counts `failed`.

Its token comes from the gatekeeper: `POST /internal/message-router/token/v1`
(`shared::message_router`), an HMAC-SHA256 over method, path, timestamp (±30 s), nonce
(replay-refused) and body hash with `MESSAGE_ROUTER_KEY` (32 base64url bytes, not the LiveKit
secret, set on both sides; unset on `serve`, the route is not mounted). The body names only the
replica; the gatekeeper's `MESSAGE_ROUTER_IDENTITY_PREFIX` fixes the identity, and the grant is
join, subscribe and publish data on the private messages room, with no track publishing and no
metadata update. The gateway keeps `/internal/message-router` private.

Both internal HMAC routes consume their nonces through `shared::signed_replay`
after signature verification, on the existing serve pool. One implicit SQL batch
calls the hash-named `social.admit_internal_request_*` function without network
waits under its scope lock; callers drain the final transaction acknowledgment
before performing work. Comms owns
`social.internal_request_authority` and `social.internal_request_nonce`; separate
fixed route domains exclude replay across replicas, key rotation and restarts.
PostgreSQL time and a durable clock high-water mark govern freshness and expiry.
The fleet caps are 262,144 Pulse nonces and 1,024 router nonces, retained for
11/61 seconds. Unavailable or uncertain SQL refuses admission; a downstream
failure requires a new signed nonce. See `DATABASE.md` "Internal signed request
replay workload" for invariants, deadlines and the coordinated rollout.


Connections take a fresh token, `MESSAGE_ROUTER_CONNECT_ATTEMPTS` (5) tries
`MESSAGE_ROUTER_CONNECT_DELAY_MS` (1,000) apart; exhausting them exits the process for its
supervisor to restart. After a final disconnect it connects again, except for a client-initiated
disconnect, a duplicate identity, a deleted room and the SIP reasons, after which the process
exits non-zero for its supervisor to restart. A reconnect aborts the packets still routing for
the old connection; SIGINT or SIGTERM lets them finish for up to 5 s, then aborts the rest and
leaves the room.

The router reads `DATABASE_URL`, `MESSAGE_ROUTER_TOKEN_URL` (https, or http to a loopback or
private address), `MESSAGE_ROUTER_KEY` or `MESSAGE_ROUTER_KEY_FILE`, and optionally
`MESSAGE_ROUTER_LIVEKIT_URL` (dialed instead of the URL the gatekeeper hands out),
`MESSAGE_ROUTER_DB_MAX_CONNECTIONS` (4) and `MESSAGE_ROUTER_METRICS_BIND`
(`127.0.0.1:5007`: `/metrics`, `/health/live`, `/health/ready` while in the room). Under
`NODE_POSTURE` island or journey its URLs must name loopback or `PUBLIC_URL`'s host. Series:
`message_delivery_total{outcome}` (`delivered`, `failed`, `rejected_oversized`,
`rate_limited`, `overloaded`), `message_batch_failures_total{reason}`,
`message_delivery_latency` (milliseconds) and `livekit_connection_status`.
Build it with `cargo build -p catalyst-message-router --features livekit`; without the
feature the crate's library and tests build without libwebrtc.

The APIs image carries it at `/bin/catalyst-message-router` (`nix build .#message-router`,
`infra/packages/message-router.nix`). `serve` never starts it. A deployment runs one container
of the APIs digest with that entrypoint and no command, one replica (the Explorer addresses
replica 0 only), restarted on every exit, after `schema` has run:

- router: `DATABASE_URL`, `MESSAGE_ROUTER_TOKEN_URL` (serve's private address; a host name
  other than `localhost` needs https), `MESSAGE_ROUTER_KEY` or `MESSAGE_ROUTER_KEY_FILE`,
  `MESSAGE_ROUTER_REPLICA=0`, `MESSAGE_ROUTER_LIVEKIT_URL` for the SFU's private address, and
  `MESSAGE_ROUTER_METRICS_BIND=0.0.0.0:5007` when a probe outside the container reads
  `/health/ready`;
- `serve`: the same `MESSAGE_ROUTER_KEY`, and `MESSAGE_ROUTER_IDENTITY_PREFIX`
  `message-router-prd` on decentraland.org or `message-router-dev` elsewhere.

## Statistics ownership and runtime

Pulse owns a separate legacy statistics population. Authenticated decoded positions enter a
bounded 1,024-event connector queue before ownership, realm and finite-position filtering.
A serialized publisher assigns a process UUID and increasing sequence; each socket disconnect
emits a removal, including duplicate devices and replaced sockets. Publish rejection or timeout
is counted and logged without retry. These observations cannot authorize room ownership.
Connector assignments exist only for moderation and participant removal; fenced delivery records
the issued room under the existing local ownership guard after Pulse and SQL authorization.

Every serve subscribes to ordered statistical changes and complete recovery frames.
Contiguous changes become visible at subscription callback completion; no periodic
timer delays the healthy change path. A gap retains the previous view until a
watermarked complete recovery arrives. HTTP, about/realms and each archive pass
retain one immutable snapshot across projection and content I/O. Cold state remains an empty
successful view, and an outage retains the last complete snapshot without public peer expiry.
Social keeps its existing topology subscription, united with World presence, and LiveKit keeps occupancy authority.
Hot-scene HTTP and archive enrichment use serve's existing content pool and shared
content denylist, preserving selected local document order before projection,
stable count sorting and top-100 selection. Thumbnails name `CONTENT_URL`, or
this node's own `/content` when it is unset; local SQL determines the corpus and
dependency failures. The
[local content source ADR](../../../../docs/adr/2026-11-12-stats-local-content-source.md)
records the accepted source semantics and preserved rendering and snapshot obligations.
The discovery subscription and original frame validation remain for transport compatibility;
they no longer maintain a connector statistics cache.

Recovery deadlines are checked between transfers. One captured checkpoint follows
its finite queued revision prefix before later changes; ongoing observations cannot
postpone it. The five-second recovery cadence excludes the current transfer, prefix
drain, encoding and checkpoint send time. Each send has a 15-second deadline;
encoding is outside it. Overflow or failed publication discards the pending prefix
and checkpoint in favor of a new complete recovery. Sequential encoding awaits do
not prevent an already-started blocking encode from outliving publisher cancellation.

Pulse also publishes its native members on this stream. Every second, on a timer of its
own that clustering does not drive, a member pass lists the wallets that hold a live native
session (ENet or WebTransport) from the snapshot and identity boards it already keeps: one
record per lower-cased wallet, with the realm the session stated (none until it states one),
its global position, and the parcel Pulse places it on (none when unplaced or outside its
grid). Scene listeners and the authoritative host are never members, and neither are the
`/ws` control members or the statistics heartbeat peers. A pass records at most one members
change: an upsert for a wallet that joined or whose realm or parcel changed since its last
published record, a remove for a wallet that left. Movement inside a parcel is not a change;
every snapshot carries all members at their current positions. The stream is published
whenever a broker URL is set. With clustering off, a feed that serves only the statistics
stream is built, and assignments, lookups, topology and discovery stay unserved. That feed
also answers producer grants and takes in heartbeats, so a Pulse with clustering off and a
broker publishes heartbeat `peers` as well as the members.

A session whose transport dies without a clean disconnect leaves the board within a bounded
time, so no member expiry of its own exists. ENet gives up on a silent peer after 5 s
(`pulse/transport/host.rs`, `ENET_PEER_TIMEOUT_MS`), and a WebTransport connection that
neither speaks nor answers its keep-alive closes after the 30 s QUIC idle timeout
(`pulse/transport/webtransport/quic.rs`, `IDLE_TIMEOUT`). Both surface as a disconnect event,
which the server loop turns into the same cleanup as a clean disconnect.

The stream's series, in Pulse's own process: `pulse_statistics_members` (members the latest
pass listed), `pulse_statistics_members_change_bytes` (encoded size of each members change),
`pulse_statistics_checkpoint_bytes` (encoded size of each snapshot, checkpoints and
recoveries) and `pulse_statistics_forced_recoveries_total{reason}` (`backlog` when queued
changes passed 4,096 or 8 MiB, `transfer` when an interrupted, oversized or link-down
transfer forced a snapshot). The size histograms span 256 B to the 64 MiB transfer cap, so
`rate(..._sum)` gives bytes per second.

Every `serve` holds one population view (`comms::population`), fed by the statistics reader's
single subscription to this stream; `archipelago.statistics.population()` reaches it. It keeps
the members indexed by wallet, by realm and by `(realm, parcel)`, and each snapshot or members
change swaps in a new immutable state, so a read never sees a mix. Pulse treats realms as
opaque strings; the view alone classifies them. Genesis is this node's `REALM_NAME`, matched
exactly. A World is a realm name ending in `.eth`, or a bare name that is the label of a
`.dcl.eth` World (`WORLDS_REALM_NAME_STRIP_ENS` advertises Worlds that way), named by its
lower-cased `world_identity` key. Anything else is "other": it counts in the total and in no
place. Genesis wins a collision: a World whose stripped name equals `REALM_NAME` is
indistinguishable from Genesis on the wire, so its members count as Genesis, while its
`.dcl.eth` spelling stays a World; a bare spelling differing from `REALM_NAME` only by case is
"other". The view says how current it is: `Fresh` when an update was applied in the last 10 s
(`FRESH_WITHIN`, two checkpoint intervals) and no gap is open, `Stale` while a gap is open or
the last update is at most 30 s old (`STALE_WITHIN`), `Unavailable` when it is older or nothing
arrived yet. A gap that outlives the 30 s window is `Unavailable`. Only `View::read()` gives one consistent state; the per-field getters each read on their own. Age is the local receipt
time, so clock skew cannot matter; `as_of()` reports Pulse's own `taken_at_ms`. A members
change copies the indexes (O(members), about once a second: Pulse's member pass interval, under the reader's `transfer` lock but not the `visible` lock); islands and discovery
changes copy nothing, and neither do peer changes (they only refresh the receipt time). A
checkpoint where no member changed realm or parcel reuses the realm and parcel indexes and
rebuilds only the wallet table. Series on the serve process: `comms_population_state{state}` (1 for the
state the view is in, 0 for the other two), `comms_population_age_seconds` (since the last
applied update; unset before the first), `comms_population_members{realm_class}` (`genesis`,
`world`, `other` for a stated realm that is neither, `none` for a member that stated no realm yet), `comms_population_gap_total` (gaps opened, once each) and
`comms_population_rebuild_seconds` (histogram: a full index rebuild from a complete snapshot; a
checkpoint that moved no one rebuilds only the wallet table and is not recorded). Gauges refresh
every second. While the view is `Unavailable` the member gauges read 0, and the state series
says the answer is unknown.

Stats and connector requests use the shared HTTP metrics on the serve process's private `/metrics` endpoint. Readiness reports the `server` check from the listener lifecycle. Serve samples connector diagnostics every 15 seconds. Pulse registers simulation and cluster metrics in its own process. See the [scrape addresses and recording conventions](../../../../docs/adr/2026-11-24-shared-service-metrics.md).

## Bus messages

Types, subjects and caps: `comms::protocol::bus`. Record reviewed channel contracts in the architecture model.

| Message | From → to | Subject | Cap, cadence | Recovery | NATS permission |
|---|---|---|---|---|---|
| Cluster change | Pulse → primary island subscriber (one unqueued subscription) | `peer.{wallet}.cluster_change` | 64 KiB; coalescing outbox | fresh lookup; rotating retained-pending hints | Pulse pub, `serve` sub |
| Cluster lookup | `serve` → Pulse, reply on private `_INBOX.` | `peer.{wallet}.cluster_lookup` | exact session request; complete reply ≤64 KiB; 2 s deadline | active re-announcement and retained pending cleanup | `serve` pub, Pulse sub; both pub/sub `_INBOX.>` |
| Fenced selection lookup | `serve` → current Pulse, reply on private `_INBOX.` | `pulse.{source_uuid_without_hyphens}.selection_lookup` | audience/epoch/source plus exact wallet/session; complete reply ≤64 KiB; 2 s request budget | fresh registered source; no stale responder on another source subject | `serve` pub, Pulse sub on its own UUID; both pub/sub `_INBOX.>` |
| Complete selection discovery | `serve` → current Pulse, reply on private `_INBOX.` | `pulse.{source_uuid_without_hyphens}.selection_view` | one immutable view shared for 30 s; ≤49,146 targets and 8 MiB canonical entries; ≤256 entries and 64 KiB per reply | exact source/epoch/request/view IDs, ordered pages, count and digest; incomplete transfer seeds nothing | `serve` pub, Pulse sub on its own UUID; both pub/sub `_INBOX.>` |
| Selection retirement | gatekeeper → Pulse, reply on private `_INBOX.` | `peer.{wallet}.selection_retirement` | exact source/session/version and optional observed identity; each direction ≤64 KiB; 2 s deadline | negative-only complete-view proof; unknown retains retry | `serve` pub, Pulse sub; both pub/sub `_INBOX.>` |
| Takeover completion | gatekeeper → Pulse | `peer.{wallet}.takeover_completed` | 1–4096 bytes; ID 1–64 bytes | resend identical ID/cutoff until authoritative acknowledgment | `serve` pub, Pulse sub |
| Islands snapshot | Pulse → social topology in every `serve` | `engine.islands` | 1 MiB, 1 s | next snapshot; online expires 5 s after the last valid one | Pulse pub, `serve` sub |
| Discovery beacon | Pulse → retained connector discovery subscription | `engine.discovery` | 10 s | next beacon; no statistics cache | Pulse pub, `serve` sub |
| Statistics producer control | connector ↔ Pulse | `archipelago.statistics.producer.v2`, private `_INBOX` replies | ≤64 KiB and broker limit; existing bounded request queue/deadline | lazy incarnation probe, candidate grant, exact confirmation; idempotent registration only | `serve` request/private reply sub, Pulse sub/private reply pub |
| Statistics observation | connector → Pulse | `archipelago.statistics.observations.v2` | ≤64 KiB and broker limit; queue 1,024; 2 s including registration | Pulse incarnation/generation and increasing cursor; at most once; no event retry | `serve` pub, Pulse sub |
| Statistics changes and recovery | Pulse → every `serve` | `archipelago.statistics.snapshots.v1` | each frame ≤min(64 KiB, broker limit); transfer ≤64 MiB; changes on observation; recovery requested every 5 s at transfer boundaries | finite queued prefix, then complete checkpoint; retain last complete view on gaps | Pulse pub, `serve` sub |
| Control position | connector → Pulse | `archipelago.control.position.v1` | 640 B | next heartbeat | `serve` pub, Pulse sub |
| Room event | webhook → every `serve`, multiplayer controller | `comms.room_events.v1` | 4 KiB; never fails the webhook | duplicates and disorder are harmless (per-sid, leave is final); each replica's 30 s complete LiveKit read; the controller's strict `GET /v1/scene-rooms` reads | `serve` pub and sub, multiplayer controller sub |

A publish returns after bounded local SDK acceptance: `Submitted` proves neither broker authorization nor delivery. Require per-process NATS credentials and subject permissions matching the producer/consumer table. Verify deployment enforcement through the private release review.

Social login/referral work and notification persistence stay inside `serve`:
authenticated login ingress commits local SQL and the existing worker handles
reward providers. They use no SQS/SNS transport and add no NATS subject. See the
[native social events ADR](../../../../docs/adr/2026-11-04-native-social-events.md).

## Social subscription fanout

Each `serve` attaches Social to its existing `CommsState::bus` link and subscribes
without a queue group to `comms.social.events.v1`. There is no second connection,
process or pool. Comms owns the subject constant; Social owns the codec, because
its protobuf types belong above Comms in the module layers.

The version-1 envelope contains a process UUID and a tagged event: a normalized
recipient plus friendship, block or private-call protobuf; community voice plus
scope and optional excluded creator; community membership status; community
deletion; an accepted friendship's two wallets, which each replica announces to
its own sockets from its own topology; or an immutable payload reference. The
decoder checks version, kind, UUIDs, normalized wallet identities, status enums
and the permitted protobuf arm. A message it rejects increments
`social_event_delivery_dropped` (`undecodable_inbound`). During a rolling
upgrade, a replica that predates an event kind rejects it, so its sockets miss
that event until the replica is upgraded.
Private REQUESTED includes only the caller, ACCEPTED alone may carry credentials,
and neither private parties nor closure notices can be added by another arm.
Private acceptance reads the caller's credential before publishing ACCEPTED, then
reads the callee's credential for the reply. An incomplete credential map returns
the source missing-property error in RPC and a generic HTTP 500. The accepted
intent remains consumed; if only the callee's grant is missing, ACCEPTED has
already been published with the caller's own grant.
The NATS subject and payload together are limited to 64 KiB. The
outbound application queue contains at most 256 messages; mutation publishers
await admission for up to five seconds. The community inbound queue contains at
most 1,000 messages and runs at most four deliveries, capped by the shared SQL
pool size. Address-targeted events need no SQL and enter subscription queues
directly in the broker callback. Queue admission timeout, community ingress
saturation or failed publish drops that event and increments
`social_event_delivery_dropped`. These operational bounds are separate from
client subscription queues; delivery beyond them is unmeasured.

Each client subscription has its own typed queue of 1,000 pending events. Unrelated
event types do not consume that queue. RPC discards its oldest pending update at
the bound; JSON closes its socket with code 1008 on the next update. Dropping a
subscription clears its queue and unregisters it. The raw 256-slot broadcast
observer API is used by domain observers and tests, not by socket subscriptions.

Social connectivity RPC permits a single large encoded profile when the guarded
writer lane is empty. Its actual bytes remain charged until the physical write
finishes; additional frames wait for the configured socket backpressure budget.
A stalled write keeps the existing five-second deadline and retires the socket.
The producer waits for each acknowledgement and rechecks topology and privacy
before writing. Other domains retain their default 16 KiB guarded-frame limit.

Ordinary Social RPC frames use an opt-in pending-message queue in the same
writer. Its source adaptive capacity is 128 messages with the defaults. The seven
`WS_TRANSPORT_*` queue, size-estimate and retry settings use numeric-prefix
parsing. Fractional queue thresholds and finite large capacities are preserved;
the queue allocates as messages arrive. Overflow or retry exhaustion closes with
1011 `RPC transport closed`. A pending head keeps its scheduled exponential
backoff across new sends; a writer drain advances the retry. Accepted frames are
removed once and retain their byte charge through physical flush. Admission
checks bytes already pending with a strict `>` threshold, so one frame can cross
the configured budget. Ordinary unary responses have no guarded-frame size cap.
After authentication, binary and text frames both feed their bytes into dRPC,
matching the source handler's ignored `isBinary` callback argument. Responses
remain binary. The source handler/transport/server fixture and a real socket test
cover the same binary and text CreatePort exchange. The Social reader observes
the shared last-activity expiry independently of a stalled physical write,
including a single accepted response with no pending retry head. This passive
observer leaves Ping emission to the writer and remains disabled at idle timeout
zero. A real stopped-reader test covers this separate expiry path.

Tokio writer admission and flush supply these acceptance and drain signals;
they do not measure uWS's kernel buffer. Source callback traces cover the queue
policy, and socket tests cover large response preservation and stopped-reader
closure. Native buffer timing and throughput equivalence remain unmeasured.
Startup refuses zero `WS_MAX_BACKPRESSURE` and nonfinite computed ordinary queue
capacities to retain bounded admission; the pinned
[native send guard](https://github.com/uNetworking/uWebSockets/blob/7fd2be6fe2afe5af55e4c25b696801beeca1da52/src/WebSocket.h#L120)
disables its limit with zero, and the source transport can compute an infinite
queue capacity. `WS_MAX_BACKPRESSURE`
still uses an unsigned integer parser, so the source's numeric-prefix,
fractional, negative and wrapping native conversion forms remain configuration
differences to check before cutover. Other users of the shared transport keep
their existing ordinary writer unless they select this queue.

Both Social socket protocols read `WS_AUTH_TIMEOUT_IN_MS` and
`WS_AUTH_SIGNATURE_EXPIRATION_IN_MS` separately using the source environment
provider's numeric-prefix parser. The authentication timer follows Node's
millisecond timer conversion: values outside 1..=2,147,483,647 schedule one
millisecond, and valid fractions are truncated. Idle timeout uses the pinned
native binding's unsigned-short conversion, accepting zero or 8..=960 seconds
after conversion. The source-executed numeric fixtures exercise these
conversions and native option admission; they do not measure native idle timer
scheduling or kernel buffering.

Both handshakes verify through `dcl_auth::request::verify_request`, the
node's one signed-request verifier ([ADR](../../../../docs/adr/2026-11-18-one-request-verifier.md)):
current payload only, the scene signer refused (400), EIP-1654 links through
the node's validator (503 when it cannot be asked). The signature window is
`WS_AUTH_SIGNATURE_EXPIRATION_IN_MS` milliseconds, else `AUTH_WINDOW_SECS`
(300 s by default, as the source service). The window bounds both sides of
now, as the source's crypto-middleware does: a timestamp up to the whole window
ahead passes (300 s by default), not only up to the 60 s cap of the
[signed-fetch window ADR](../../../../docs/adr/2026-11-13-signed-fetch-window.md),
which records this exception (`future_bound_follows_window`). A zero, negative
or NaN value accepts only the current millisecond and an infinite one bounds
neither side. A timestamp equal to the current time passes under any of them,
where the source refuses it under a negative window. The timestamp is digits only, where the source reads it as a
JavaScript Number: the `timestamps` cases of `ws-numbers-source-cases.json`
are replayed against these rules, and the other forms the source accepts
(`0x…`, `…e0`, padded) are refused.

Social signatures bind the source protocol paths: `/` for RPC, and `/v1/stream`
for both JSON handshakes. Connecting through `/social-rpc` or
`/social-rpc/v1/stream` keeps those signed paths; `x-original-path`, in the
upgrade request or the frame, does not expand them. A signature over the
mounted alias itself (`/social-rpc`, `/social-rpc/v1/stream`) is also accepted,
checked only after the source path answered 401; the source refuses it.
Actual source verifier captures and real socket replays cover 81
combinations. The Bevy Social client, the Unity explorer and
`social-rpc-client-js` sign `/`.

A fleet configures the same `NATS_URL` on every Serve process. A single Serve process may opt into brokerless local messaging with `SERVE_STANDALONE=true`. Brokerless startup requires `ARCHIPELAGO_CONTROL_V4_AUDIENCE` to be unset.

When the shared bus is enabled, Social registers its event subscription before
checking the existing NATS subscription readiness fence. Until the first ready
transition, valid RPC and JSON WebSocket upgrade requests receive an empty HTTP
503 before authentication, socket admission, or a 101 response. Other HTTP routes,
ordinary fallback requests, and local mode remain available. The retained Social
subscription and readiness poll run in the existing fanout job. Admission stays
open through later outages. Bus publication remains transient and at most once.
When an established Social subscription reconnects, its replica checks for
unanswered private calls and signals peers on the existing Social subject.
Each receiving replica checks its own open private-voice subscriptions. Ordinary
rings use the live socket path. At delivery, a recovered ring checks that the
original call is still pending for this recipient and within its lifetime.
The incoming-call lookup on socket reconnect also checks expiry. Recovery
and the lookup hide a call when either party has blocked the other. If a
catch-up signal is lost, the caller can redial. See the [private-ring decision](../../../../docs/adr/2026-12-02-pending-private-call-rings.md).

The pinned source starts its standalone RPC listener only after Redis connects
and all nine subscription registrations finish. Executed component/lifecycle
captures cover delayed connections, delayed subscriptions, subscription failure,
and an outage after startup. The monolith's pre-upgrade 503 is an operational
difference from that closed listener; it does not wait within an HTTP request or
hold authentication age and socket slots while startup is pending. The controlled
startup tests exercise both protocols and delivery after the fence; the separate
real-broker tests cover live cross-replica delivery.

Oversized community voice metadata is stored as one immutable binary protobuf
snapshot in `social.event_payloads`, with a UUID and a 24-hour expiry, before a
small reference is published. A subscriber reads that exact snapshot through its
existing SQL pool, validates it, and delivers it locally. Stored snapshots cannot
contain references or private-call credentials. Separate START snapshots remain
separate across END, privacy edits and a later START; metadata is never truncated.
A payload row is a transport cache, not an outbox, replay log or delivery receipt.

A mutation is delivered locally before its bus hint is queued. The origin drops
its own loopback; address-targeted deliveries preserve the order observed from
that publisher. Community handlers can complete out of order, as the source's
async handlers can. Concurrent publishers have no total order. Community workers
allow five seconds per delivery. Community fanout reads subscriber membership in
pages of 256 and re-reads current privacy for START. Member removal and deletion
status reach the removed member without requiring it to remain a member. Pulse
connectivity is already derived locally by every replica and never crosses this
subject, preventing duplicate global announcements.

Authentication is the configured internal NATS link; the event envelope does not
supply client authority. Routing checks still run in Social, and the existing
connectivity delivery guards re-check privacy and shared membership before handing
an item to a socket. Public client sockets cannot publish this internal subject.

Delivery remains transient and at most once, as Redis pub/sub in
`decentraland/social-service-ea` at `b6b2cefefdf727b2ed47ddb887e77d226a41eea6`.
A disconnect may lose hints; the existing broker reconnects and restores its
subscriptions. There is no per-event retry, forced client closure, sequence ledger,
or promise to replay missed bus updates. Private rings are derived from current pending state. A new friend-connectivity subscription starts
with online friends only; community connectivity starts with live events.

Community START facts are Social-owned rows in
`social.community_voice_notifications`: the exact case-sensitive raw key, canonical
community UUID, scope, generation and expiry. Raw UUID spellings retain independent
audiences and TTLs; only membership and media use the canonical UUID. The polling
job runs every `COMMUNITY_VOICE_CHAT_POLLING_JOB_INTERVAL` milliseconds (45,000 by
default), reads raw PK pages of 64 and asks the existing Comms liveness query. Active
entries refresh their 24-hour expiry without changing scope or generation; inactive
fresh entries are claimed by raw key plus generation and announce END once. Expired
entries are cleared without an event. Explicit END claims only its supplied raw key
before media teardown and restores it on failure only if that key remains absent.
Other aliases await the poll; a canonical media closure does not clear their facts.
Generation checks fence notification metadata without making external media END
atomic with START. The same job removes at most 64 expired spill rows per pass.


## Room recovery

The canonical contract is `library/protocol/proto/decentraland/pulse/pulse_clusters.proto`.
Pulse commits each completed assignment pass and its recovery state before producing hints.
A process-lifetime source incarnation and checked assignment version distinguish replacement
and expiry; unchanged passes preserve identity. Live registration and control-owner checks
invalidate stale active lookups between passes. Ready snapshots record potential credential
exposure, so an intermediate assignment blocked by cleanup does not invent another predecessor.

Snapshots and persisted admission stamps retain selected origin and exact identity. Native
registration reserves precedence even without usable coordinates and invalidates earlier legacy
evidence until a completed pass installs a fresh version. Unknown and cleanup-only evidence
cannot mint or refresh credentials. Legacy v1/v2 readers share the wallet capacity; mixed
authority is withheld without a grounded common allocator-domain proof. The ordinary connector
emits v2 intents after independent verified-session registration. The newest completed live
transport with a fresh valid heartbeat supplies the wallet candidate; replacement or promotion
allocates a new sequence-backed candidate epoch. Gatekeeper acquires and renews only positively
selected realm bindings, including native selection without `/ws`. It replaces only a known
exact owned predecessor or a lapsed row. Fresh unknown same-session rows are borrowed read-only;
fresh foreign sessions remain conflicts. Socket delivery retains the exact transport, immutable
admission stamp and committed SQL fence. SQL timeouts retain before/after identities and their
existing queue credit until conditional reconciliation. No old row is restored or broadly released.
Ownership loss stops renewal; the existing 90-second lease bounds residual authority. These
paths require the coordinated maintenance cutover in the
[selected evidence ADR](../../../../docs/adr/2026-11-12-pulse-selected-room-evidence.md);
source implementation alone does not establish rollout readiness.

Borrowing, conflict and unknown lookup retain a bounded selected retry obligation.
An explicit current-source retirement reply from Pulse's fresh complete selection
view can end it only when no current owner, blocked/pending cleanup, native
reservation or newly ingested candidate is present. Missing positive snapshots and
cache or SQL expiry do not prove absence. The complete view retains every current
and unfinished record. Gatekeeper settles exact SQL attempts and their credits
before retiring the unchanged local slot; desired generation, selected identity
and outstanding lease guards preserve concurrent successors. Retirement neither
writes a foreign row nor releases a settled owner. Either retirement keeps the slot's
exact owned fact inside the selected bound; the wallet's next selection then replaces
its own fresh row without waiting for the lease.

A registered older epoch can instead retire after a complete newer-generation
discovery pass, a final current-binding check and the original operation-grant
window. Exact uncertain SQL settlement and unchanged epoch/source/generation/map
identity with no extra slot handles remain required. Unidentified historical source
UUIDs stay retained; UUID inequality alone proves no supersession. Independent
cleanup and takeover obligations keep their existing owners. Wallets present in the
sorted complete current view keep their exact predecessors until reseeding; absent
old wallets can still retire to free capacity.

Fenced recovery first asks LiveKit whether the wallet already holds its island room:
`ListRooms` names the room, and only a listed room's participant is read. An orphaned room,
left listed by a node that stopped without closing it, answers that read 503 after about 3 s
until presence recovery re-homes it ([ADR](../../../../docs/adr/2026-12-09-rehome-orphaned-livekit-rooms.md)). The listing and the read together are cut at
4 s, inside the 10 s recovery budget. A recovery reads the occupant again after minting; when the budget ends during that second read it is dropped without a report, after the first read already reported. A failed or cut read delays that wallet's next
reconciliation 10 s, then 20 s, then 30 s for each further failure, well inside the realm row's
90 s lapse; a successful read or a new desire resets the delay, and a read begun before a new
desire sets none. The failure is logged with LiveKit's status.

Discovery runs as a cooperative future inside the existing subscriber job. It
retains one complete bounded target vector and rotates through 128-target batches,
reclaims eligible obsolete slots and seeds ordinary reconciliation. This reconstructs
unchanged targets after restart or dropped hints without requiring a native reconnect.
Entries remain hints: fresh per-target selection and SQL authority still decide
admission. Runtime recovery duration and admission under full generation churn
remain unverified. Slot occupancy and cap refusals are exposed as
`comms_cluster_selected_slots` and `comms_cluster_selected_slot_refused_total`.

Maintenance retries rotate with bounded item, lifetime-credit and running reservations;
event and durable takeover lanes retain headroom. Cold hint-only work is limited to
112 of 128 maintenance items and lifetime credits and eight of 16 maintenance runners;
known-owned and unfinished targets retain the remaining reserve, run first and rotate
separately without overtaking earlier work in the same wallet. Healthy exact owned targets wait
until their 30-second renewal is due, while unknown or unfinished targets retry after
five seconds. Capacity notifications refill batches without a global five-second
throughput limit. The full shutdown settlement scan remains independent of due filtering.
These bounds do not establish measured recovery duration or useful throughput.

Pulse budgets 24,573 simultaneous distinct transport/control wallets and one equally sized
churn cohort, for 49,146 retained wallet records, with at most 32 pending operations per
wallet. Complete plans are bounded to 64 KiB; overflow never becomes a truncated ready reply.
Unfinished or blocked records never expire. Other records require both 300-pass retention
and the confirmed floor's 15-second clock grace. Exact retained inactive sessions can finish
pending cleanup without a socket. Their last completion makes lookup unavailable, preventing
inactive admission. Further churn can exhaust the finite reserve; it is not a production
throughput measurement or an unlimited availability guarantee.

A completion removes only its matching retained operation. Its positive whole-second cutoff
must exceed that operation's prior floor and remain within the JavaScript safe-integer range;
the aggregate floor takes the maximum. Duplicate or unknown IDs cannot advance it. Gatekeeper
separately bounds arithmetic, waits for the floor plus its one-second clock allowance and
refuses waits of 60 seconds or more. Signing chooses the greater of the Pulse/durable wallet
floor and current Unix time less that allowance. A positively settled Cloud removal must
finish before the cutoff minus the allowance; otherwise only that known-settled operation
may obtain fresh authority and a higher cutoff. Unknown outcomes never gain a retry.

Gatekeeper owns three typed shared PostgreSQL relations: permanent wallet admission
fences/generations/floors, immutable per-RPC cleanup attempts and logical Pulse takeover
receipts. The key spans all Pulse sources and configured/unconfigured ownership in the
shared database. The unresolved dispatch marker commits before RPC; remote calls start only after that
SQL transaction ends. Short transactions lock wallet before assignment/intent rows;
there is no NATS or SFU await while SQL locks are held. The primary's island subscriber
dispatches Pulse takeover cleanup. The holder of the `comms-livekit-ban-removal` lease
processes queued moderation removals, including those enqueued by a socket ban sweep.
Every island removal, including connector and moderation enforcement, uses this same
wallet safety with real operation/intent provenance; enforcement never fabricates a Pulse
operation or completion. Lift/delete/claim expiry and room closure do not delete hazards.

The cap of 10,000 counts outstanding logical obligations, not permanent fence rows or
all historical attempts. Unknown timeout, cancellation or disconnect stays admission-closed
across gatekeeper restart and never retries or expires. Confirmed takeover work replays its
original completion/cutoff until fresh authoritative acknowledgment, without repeating
removal; its confirmed durable floor survives acknowledgment and compaction. Maintenance
visits at most 16 wallets/pass and deletes at most 64 eligible receipts plus 64 attempts per
wallet while preserving floors, unknown and unacknowledged work. These bounds limit
mutations, not candidate scans or latency. A strict definite rejection can prepare a new
immutable attempt under current authority. Typed room-missing can permit ensuring the room
and rechecking; creation is never completion. Positively settled self-hosted quarantine
requires a full maximum 60-second issuer lifetime plus 60-second verifier leeway and
2-second safety allowance, including a fresh process's monotonic observation, before a
separately recorded final removal. Unknown final work stays closed.

Internal admission stamps carry exact wallet/session/realm/cluster/source/version, Pulse
floor, durable generation/floor and chosen credential `nbf` through existing assignment JSON
and socket queues. Configured queued credentials also retain their exact committed
TokenFence. These fields are private; client packets are unchanged. Every signing,
publication, refresh and dequeued-consumption boundary checks shared durable safety and
fresh Pulse authority. Configured final SQL authorization checks owner session/epoch/revision/token,
policy and current database-clock freshness after potentially blocking owner acquisition;
refresh includes the presented device. Queued output then checks current local owner/permit.
An old candidate never adopts a newer stamp or fence. All serves connect their existing
NATS link for nondestructive verification and signed refresh. Only the connector primary
runs the island subscriber. A cleanup standby can resume known-settled moderation work
under its removal lease. Unknown dispatches keep admission closed. Database or authority
failure denies. These finite snapshots do not make remote cleanup or physical network
output atomic with later ownership/policy changes.

Lost hints and lost confirmed acknowledgments can recover while Pulse retains its ledger;
positively confirmed fenced recovery and replica refresh use the same durable safety.
Gatekeeper restart preserves hazards; it does not turn unknown outcomes into completion.
Recovery procedures must establish safe admission, participant cleanup and token lifecycle
boundaries before reopening traffic. Verify those requirements, deployment routing and
rollout readiness through the private acceptance review before release.

## Scene host

As built, hosting is still `worlds::scene_state`: the old own-socket contract (`/ws/{scene}`,
one in-process V8 isolate per scene), which cannot run current SDK multiplayer scenes. The
decided target uses the room-participant contract (the server joins the scene's LiveKit room
as `authoritative-server`) with one pod per scene
([ADR](../../../../docs/adr/2026-11-28-multiplayer-pod-per-scene.md)); none of it is merged yet.
Production moves to it in one switchover, with no period in which the earlier shared server hosts
some scenes. LiveKit is the node's own server or LiveKit Cloud, chosen by the gatekeeper's
configuration; nothing below depends on which.

**Controller.** The multiplayer controller (`catalyst-multiplayer`) runs as its own deployment
with two replicas and the right to create pods in the scenes namespace only.
- It starts a pod on the first join for a scene with `authoritativeMultiplayer`, keyed by
  canonical room and entity hash; the pod name is derived from both, so two replicas cannot
  start the same scene twice. A Genesis City room is `scene:<REALM_NAME>:<hash>`: the controller
  reads the node's realm name from its `/about` once at startup (`MULTIPLAYER_GENESIS_ABOUT_URL`;
  unset, the content URL's node) and hosts no other shared realm, `scene:main:` on a node named
  otherwise included; `main` stays Genesis City's id on the gatekeeper's routes. A redeploy is a
  new entity hash: a new pod, and the old one drains.
- Room events first pass the checks that need no cluster read (realm allow and deny lists, the
  verdict caches); a refused event counts as
  `multiplayer_room_events_total{outcome="refused"}`.
- It stops a pod 60 s (`MULTIPLAYER_EMPTY_GRACE_SECS`) after its room empties. A pod whose scene
  is no longer active is drained only when the content server names another entity at its base
  parcel; when nothing is active there (an undeployed scene, or a content server that lost its
  view), the roster alone decides, so the pod keeps running while its room has players. A pod
  whose scene moved off its recorded base is stopped (`reason="misplaced"`).
- It keeps no state of its own. On start it rebuilds from the scene pods in the cluster; each pod
  carries its scene key, realm, base parcel, entity hash and execution id, and the time its room
  emptied, so a controller restart leaves engines running and the stop deadline survives.
  Both replicas act on every event: a create of an existing pod name is a no-op and a delete is
  idempotent. The start window and the verdict cache are per-replica memory that a restart
  clears, so two replicas allow up to twice the per-replica start cap. The failure cooldown is
  held on the pod, so both replicas and a controller restart honour it. A pod whose
  `multiplayer.decentraland.org/schema` label is not `1` is skipped, never deleted.
- While a scene's room has players it never gives up on that scene. Container restarts never fail
  a pod: the kubelet's CrashLoopBackOff spaces them, up to 5 minutes, and a crash-looping pod in an
  occupied room is kept and reported. A pod fails when it is in phase `Failed` (evicted
  included), when its supervisor's current or last termination is exit 78
  ([contract](multiplayer-channels.md#credentials-endpoint)), or when it is stuck: created more
  than `MULTIPLAYER_STUCK_AFTER_SECS` (300) ago and still `Pending`, or a container waits
  on an image pull or a container-create error. A failed pod is kept and stamped
  `multiplayer.decentraland.org/failed-at`, which refuses it credentials, for the failure cooldown
  (`MULTIPLAYER_FAILURE_COOLDOWN_SECS`, 60 s); its deterministic name holds both replicas
  and any join off. Once the cooldown ends, either replica deletes it and starts the room again if
  the strict roster reads players. A pod deleted or drained from outside is restarted on the
  next pass or the next join when its room has players; the controller does not watch pods. Retries take at most half the start cap, and one start per window is
  kept for a retry while a failed scene awaits replacement, so neither fresh joins nor retries
  starve. An empty room still gets the normal grace stop.
- It reports failures with `multiplayer_occupied_failures_total` (counter),
  `multiplayer_failing_occupied_scenes` (gauge) and `multiplayer_starts_total{outcome="pod_cap"}`.
  Alert on `max_over_time(multiplayer_failing_occupied_scenes[15m]) > 0` or on the
  counter's `increase`: the gauge drops to 0 while a replacement or a restarted container briefly
  runs. Room events not queued because the pending set is full count as
  `multiplayer_room_events_total{outcome="pending_full"}` (the occupied list retries them),
  a failed pod deleted after its cooldown as `multiplayer_stops_total{reason="failed"}`, and
  failed reads as `multiplayer_upstream_failures_total{kind}` (`roster`, `occupied`, `content`,
  `adapter`, `adapter_refused`); a steady rate is a pod that cannot stop or join.
  Warnings carry `scene` and `room`: "a scene pod failed while its room has players;
  replacing it after the cooldown" (with `failures`), and "a scene pod is crash looping while its
  room has players", logged once when the pod enters that state.
- It reconciles room occupancy on start and every 15 s (`MULTIPLAYER_RECONCILE_INTERVAL_SECS`),
  since `comms.room_events.v1` is at most once: a missed leave must not keep a pod forever and a
  missed join must not leave a room without a server. Each pass reads the occupied scene rooms
  once, `GET /comms-gatekeeper/v1/scene-rooms?occupied=true`, as candidates. A room is occupied
  only if its strict roster, `GET /comms-gatekeeper/v1/scene-rooms/{realm}/{sceneId}`, lists
  wallets: the listed count includes the server and any stream ingress. A listed room without a
  pod starts only after that read. Both routes are signed by the
  authoritative key and answer an error, never an empty room, when LiveKit cannot be read; an
  error never stamps a room empty or stops a pod. A roster 400 (the room cannot exist) reads as
  empty. The controller's gatekeeper timeout is 8 s. The webhook publishes each canonical scene
  and world room join and leave on the feed (`gatekeeper::webhook`). The NATS connection and
  subscription are retried every 5 s; a broker outage never stops the process.
- It keeps the legacy guards: 6 starts per 60 s per replica (retries take at most half), a
  failure cooldown held on the pod, denied world names, the realm-name check against the entity's
  own world name and the non-multiplayer verdict cache. A soft cap of 200 scene pods
  (`MULTIPLAYER_MAX_SCENE_PODS`) bounds cost; it counts the namespace's non-terminating pods just
  before each start, so two replicas starting at the cap can both pass. Metadata comes from the
  content server's `POST /entities/active` for Genesis City and the worlds content server's
  `/contents/{hash}` and `POST /world/{name}/scenes` for a world (5 s timeout, verdict cached per
  entity hash). An allow-list gates hosting: `MULTIPLAYER_ALLOWED_REALMS` (world names, `main`
  for Genesis City, or `*`), empty by default, so nothing is hosted until realms are listed. `*`
  hosts every realm and is for development only while scenes on one node share a kernel; a
  realm dropped from the allow-list or added to the deny list has its pods stopped on the next
  pass. `MULTIPLAYER_MAX_SCENE_PARCELS` is the largest scene hosted, in parcels (default 4096).
  Pulse bounds a pod's listener by its grant, not by `PULSE_SCENE_LISTENER_MAX_PARCELS`, so the
  two are set independently. Pulse has no limit of its own on a grant's area below the map, so
  this cap also sizes what each pod's listener costs Pulse: the work per update and the cells
  walked each tick grow with it. A scene with a parcel off Pulse's map (x −152 to 165,
  y −152 to 160) or a grant over 1536 bytes is not hosted either.
- It serves only the credentials endpoint, `/metrics` and `/health/*`: the legacy `/debug/*`
  routes are not carried over, and local preview is not hosted. `/health/ready` fails once no
  pass has completed for 3 reconcile intervals plus 5 minutes. It refuses to start when it cannot
  derive the engine's `--realm` ([contract](multiplayer-channels.md#engine-control-channel-additions)).
- Rollout: the gatekeeper's strict scene room routes and an engine image built with
  `--require-pulse-grant` must be live before the controller. The supervisor always asks
  for a credits delegation and the controller always mints it with the `Assignment` line; no
  switch turns that off. So the controller must not be deployed before credits-server #654
  and an engine whose delegation parser accepts the line (#3462) are live; both refuse it
  today. The scenes namespace's admission
  policy, RBAC and network policies are deploy prerequisites: without them the credentials
  endpoint's image and annotation checks prove nothing. Confining the scene host with Landlock and
  seccomp is not merged yet and is required before hosting arbitrary creators' scenes.

**Credentials.** The controller holds the authoritative key and issues credentials to scene pods;
there is no separate minter. It signs `POST /get-server-scene-adapter` for the room adapter (the
gatekeeper alone holds the LiveKit secret) and signs the storage delegations (45 minutes by
default), the credits delegations (15 minutes) and the Pulse grants (55 minutes). A pod asks the
controller's credentials endpoint, `POST /internal/multiplayer/v1/credentials`, which takes no
scene parameter: the caller is authenticated by its projected service account token, and the
controller issues only for the scene it assigned to that pod (read from the pod, so either
replica answers), after re-checking the entity against the content server, rate limited per pod.
An admission policy pins the scene image and security profile. The engine's control channel
carries storage delegations, credits delegations and Pulse grants
([control-channel contract](multiplayer-channels.md#engine-control-channel-additions)); the
engine refuses a credits delegation until its parser accepts the claim's `Assignment` line.

**Scene pod.**
- The engine container runs bevy-explorer `headless --orchestrated --require-pulse-grant` with a
  guest wallet and no credentials. Its `--realm` is the node's Genesis City realm, and
  `MULTIPLAYER_ENGINE_SERVICE_URLS` points it at this deployment's services: per-service URL
  overrides (`--<service> <url>`) and optionally `base-domain=<domain>`, passed as
  `--base-domain`, which composes every service not listed. Without `base-domain` a service not
  listed is a `decentraland.org` host, and the controller warns at startup. Accepting `--gateway`
  in headless is a follow-up. Its `HOME` is an `emptyDir` (`MULTIPLAYER_ENGINE_HOME_SIZE`, 1 GiB)
  for session logs, scene locks and the asset cache; past it the kubelet evicts the pod and the
  controller replaces it. Besides the
  [control-channel additions](multiplayer-channels.md#engine-control-channel-additions),
  one engine change is left: report a room joined only once LiveKit confirms it.
- Pods keep receiving credentials on the images recorded on them at creation; a change to the
  configured images never stops or refuses a running pod, which is replaced by the current pair
  when its room empties ([contract](multiplayer-channels.md#credentials-endpoint)).
- The supervisor container holds the pod identity token, bridges the engine's stdin/stdout control
  channel through two FIFOs, sends the pod's single `add-scene` (re-sent with a fresh adapter only
  to re-dial the same scene's room), answers delegation and grant requests from the credentials
  endpoint, maps `scene-live` (after `add-scene`), `scene-broken` and fatal refusals to pod
  readiness and exit codes, and exports the scene's `@scene-log` and `@scene-stats` lines over
  OTLP with a per-scene rate limit. Its `/health/live` answers 503 once the control loop has not
  beaten for 30 s, and the controller gives it a liveness probe there.
- Isolation: a dedicated, tainted node pool on ARM64; the restricted pod security level; network
  policy that admits only the credentials endpoint, the telemetry collector, public addresses
  (LiveKit, Pulse, the node's public APIs, whatever the scene fetches) and DNS on port 53 at any
  address; non-root, read-only root filesystem, no capabilities,
  no privilege escalation. Confining the scene host process with Landlock and seccomp is planned,
  not in place. Scenes on one node share
  its kernel, an accepted limit to revisit before hosting arbitrary creators' scenes.
- Sizing: request 384 MiB and 0.25 CPU, limit 512 MiB, from a one-scene idle run on ARM64 (flat
  300 to 370 MiB, about 0.11 core); a run with players is pending. One-scene pods pass
  `--scene-threads 2` (`MULTIPLAYER_SCENE_THREADS`).

**Code.** The controller is the crate and binary `catalyst-multiplayer`
(`services/catalyst/multiplayer`, not linked by `serve`), using `kube` and `k8s-openapi`; the
supervisor is the crate and binary `catalyst-scene-supervisor`
(`services/catalyst/scene-supervisor`). Channel contracts (pod metadata, credentials endpoint,
control-channel additions, Pulse grant, telemetry export):
[multiplayer-channels.md](multiplayer-channels.md).

**Telemetry.** A collector in the cluster alone holds the store's writer credentials and overwrites
scene labels from the sending pod's identity. The store is a ClickHouse instance in the cluster
with the legacy tables plus an `InsertedAt` column, and 7-day retention. A per-scene daily quota
is not built. The creator insights service, `catalyst-scene-insights`, reads the store with
reader credentials only and serves scenes under `/v1/realms/{realm}/scenes/{parcel}/…` to the
`insights` scoped login; its design is in `docs/adr/2026-11-29-scene-insights-server.md`. The
legacy TypeScript service is not deployed.

**Shared rules.**
- Presence, world capacity and the room-empty rule exclude `authoritative-server`.
- Pulse admits a scene listener two ways. A handshake whose wallet is
  `AUTHORITATIVE_SERVER_ADDRESS` or one of `PULSE_SCENE_LISTENER_WALLETS` (`catalyst secrets init`
  copies the address into Pulse's file) is admitted without a grant and unscoped; a grant it
  presents is ignored. Any other listener needs a scene-listener grant signed by
  `AUTHORITATIVE_SERVER_ADDRESS` and bound to the address that signs its handshake
  ([contract](multiplayer-channels.md#pulse-scene-listener-grant)): the handshake AoI must lie
  inside the grant's realm and parcels, later updates are clipped to it, and the session ends
  with `AuthFailed` (3) once the grant has expired. A grant that fails is refused with
  disconnect 20, and a listener with neither a configured wallet nor a grant with `AuthFailed`
  (3). `AUTHORITATIVE_SERVER_ADDRESS` both signs grants and listens as the shared scene host. An
  engine started with `--require-pulse-grant` opens its listener only with a grant from
  `add-scene`. Verify this requirement through the private acceptance review.
- For an authenticated authoritative host, a granted listener or a trusted source IP, Pulse waives the parcel budget on handshakes and updates with an encoded area of interest up to 4096 bytes. A granted listener is bounded by its grant instead: an announcement whose rectangles cover more granted parcels than the grant names, counted per rectangle, is refused with 19. Additional listener wallets use the configured parcel budget.

The current socket host independently rechecks bounded batches of local
connections even when its optional scene-maintenance sweep is disabled. It reads
Social's retained `world_access_rechecks` revision before and after admission and
on recovery, without claiming Comms' queue. A changed access revision invalidates
an old carried secret grant; a delayed hint cannot invalidate a connection
admitted under the replacement revision. Unknown authority keeps existing
connections and refuses fresh admission. Every serve also invalidates occupancy
when it receives a recognized room join/leave, before any optional topology
lookup. Complete presence reads remain the lost-event recovery path.

## Room recovery observations

Explicit room-creating presenter operations use the live `CreateRoom` response
and conditional SQL adoption, including the captured webhook lifecycle state.
Passive inventory cannot replace a SID or discard its grants. Every serve drains
due metadata work independently of its sixty-second inventory job; a successful
complete absence parks only unchanged schedules while preserving authority.
Root forwards recognized world hints to the host, which prioritizes hosted worlds
without starving its global authority pass. Cast parses supported command packets
before its SQL authority check and never substitutes a positive permission cache.

## Acceptance evidence

Read the architecture decisions, divergence findings and readiness evidence supplied for the task before planning or claiming deployment. Record missing implementation, measured capacity, live-client verification and required private security review there. Public ownership guidance does not itself establish readiness.

Default process metrics use actual OS data: fractional user/system/total CPU, process start time and resident bytes on Windows and Linux; Linux additionally exposes virtual/data-segment bytes and open/max file descriptors. The Linux CPU source has kernel clock-tick resolution. Unavailable measurements are omitted; Node/V8 runtime measurements are not synthesized. The private process scrape samples the OS once per request.
