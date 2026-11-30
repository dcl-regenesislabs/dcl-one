# Multiplayer hosting runs one pod per scene

- Status: Accepted
- Date: 2026-11-28

## Context

Scenes that declare `authoritativeMultiplayer` need a server: something that
watches room joins and leaves, starts the headless engine for the scene, gives it
a room token and storage and credits delegations without handing it the
authoritative key, renews them, and stops it when the room empties. dcl-one has
no such service ([#1526](https://github.com/decentraland/dcl-one/issues/1526)).
The in-tree scene host (`worlds::scene_state`) is off by default and cannot run
current SDK multiplayer scenes.

The legacy multiplayer server runs every scene in one shared engine process. A
scene that crashes or exhausts memory takes the others down, per-scene CPU and
memory cannot be limited, and a scene that escapes the runtime sits next to every
other scene and the parent that holds the key. The earlier design in
`comms-crate.md` narrowed that to one engine per world on a single instance; the
same problems remain within a world.

## Decision

**Home.** `multiplayer-hosting` lives in dcl-one.

**One pod per scene.** Each hosted scene runs in its own pod, keyed by the
canonical room and the scene's entity hash, running the headless engine with
`--orchestrated` and exactly one scene. A Genesis City room carries the node's
realm name (`scene:<REALM_NAME>:<hash>`, the realm players sign); `main` stays
Genesis City's id for the allow list, storage and the gatekeeper's routes.
Each scene gets its own CPU and memory limits and its own failure and
compromise boundary. A redeploy is a new entity
hash and therefore a new pod; the old one drains.

**Controller.** A controller deployment with two replicas creates and deletes
scene pods. It keeps no state of its own: on start it rebuilds its view from the
scene pods in the cluster, and the deterministic pod name fences two replicas
starting the same scene. It consumes room joins and leaves, reconciles occupancy
on start and on every pass (the feed is at most once) against the gatekeeper's
strict scene-room reads, which answer an error rather than an empty room when
LiveKit cannot be read, and stops a pod 60 seconds (configurable) after its
room empties. It carries over the legacy guards: start caps, the kubelet's
restart backoff, a failure cooldown with retries while the room has players, a
scene pod cap, denied world names, the realm-name check against the entity's own
world name and the non-multiplayer verdict cache.

**Failures.** While a scene's room has players, the controller never gives up on
that scene. Container restarts never fail a pod: the kubelet's CrashLoopBackOff
spaces them, up to 5 minutes, for as long as the pod lives, and a crash-looping
pod in an occupied room is kept and reported. A pod in phase `Failed` (evicted
included), whose supervisor's current or last termination is exit 78, or that
is stuck (still `Pending`, or waiting on an image pull or container creation,
5 minutes after it was created) has failed. It is kept, stamped with the time it
failed and refused minting for the failure cooldown, so the cooldown lives in
the cluster: both replicas and a restarted controller honour it. When the
cooldown ends either replica deletes it and starts the room again if the roster
reads players. A pod deleted or drained from outside is restarted at once when
its room has players.
Retries take at most half the start cap, and one start per window is kept for a
retry, so neither fresh joins nor failing scenes starve. An empty room still
gets the normal grace stop.

**Guard limits.** Each replica allows 6 starts per 60 s, of which retries take at
most half, and keeps its start window in memory, so a controller restart clears
it; the legacy service has no global start cap either. A soft cap of 200 scene
pods bounds cost.

**Credentials stay in the controller.** There is no separate minter service. The
controller holds the authoritative key: it signs the gatekeeper's
`POST /get-server-scene-adapter` for the room adapter and signs the storage and
credits delegations. The LiveKit secret stays with the gatekeeper alone. Scene
pods obtain credentials from a controller mint endpoint that takes no scene
parameter: the caller is authenticated by its pod identity (a projected service
account token), and the controller mints only for the scene it assigned to that
pod. An admission policy pins the scene image and security profile, so a pod
built from another image cannot obtain an identity that mints. The same endpoint
issues the Pulse scene-listener grant (below).

**Images.** No pod is stopped or refused minting because the configured images
changed. The controller records the engine and supervisor images on each pod at
creation. The mint accepts a pod whose spec images are pinned by digest and equal
to that record, whatever the current configuration says. New pods always get the
current pair; an old pod keeps minting until it stops for its own reasons, and is
replaced by the current pair when its room empties. This trusts the admission
policy to let only the controller create or change scene pods, to refuse
ephemeral containers, and to refuse any update to a container image, a label or
a hosting annotation other than the room-empty time and the one-time failure
stamp.
The mint refuses a pod that is not exactly the engine and the supervisor sidecar.

**Scene pod.** Two containers. The engine container holds no credentials and no
service account token. A supervisor sidecar holds the pod identity token, bridges
the engine's stdin/stdout control channel, sends the pod's single `add-scene`
(re-sent only to re-dial the same scene's room), relays delegation renewals from
the mint endpoint and exports the scene's telemetry.

**Isolation, first version.** A dedicated, tainted node pool for scene pods;
the restricted pod security level on the scenes namespace; network policy that
lets scene pods reach only LiveKit, Pulse, the mint endpoint, the telemetry
collector and public endpoints, never the cluster, the private network or the
instance metadata endpoint; hardened containers (non-root, read-only root
filesystem, no capabilities, no privilege escalation); and the engine's own
Landlock and seccomp sandbox
([#2781](https://github.com/decentraland/dcl-one/issues/2781)). No sandboxed
container runtime or per-pod virtual machine for now. Accepted limit: scenes on
one node share a kernel, and a kernel-level escape is root on that node. Network
policy is enforced on the node itself, so root gets past it: it reaches the other
scenes on that node, the private network, the instance metadata endpoint (the
node's cloud role) and the kubelet's credentials. The authoritative key is out of
its reach only because the controller never runs on the tainted pool. Revisit
before hosting arbitrary creators' scenes.

**Telemetry.** The supervisor exports the scene's logs and stats over OTLP to a
telemetry collector in the cluster. The collector alone holds the store's writer
credentials and overwrites the scene labels on every record from the sending pod's
identity, among them the scene's source (`dcl-one`, or `org` for a decentraland.org scene),
which the store keeps next to the scene key because the two networks' keys can collide. The per-scene daily quota is not built yet; the open proposal enforces
it in the store rather than in the collector. The store is its own ClickHouse
instance in the cluster, not the legacy store, with the legacy tables and 7-day
retention. The creator insights service reads it with reader credentials only (below).

**Sizing.** Request 384 MiB and 0.25 CPU, limit 512 MiB. One scene on a native
ARM64 node with no players for 64 minutes used 300 to 370 MiB (peak 374 MiB),
flat after the first 2 minutes, about 0.11 of a core, and was live 0.3 to 0.4 s
after the container started. A run with players can still change these figures
([#2779](https://github.com/decentraland/dcl-one/issues/2779)). One-scene pods
pass a small `--scene-threads`.

**Architecture.** The scene node pool is ARM64, which needs the Linux ARM64
engine build and image ([#2780](https://github.com/decentraland/dcl-one/issues/2780)).

**Code home.** The controller is a new crate and binary,
`services/catalyst/multiplayer-hosting`, which `serve` does not link. It reaches
the cluster API through `kube` and `k8s-openapi`, which must pass cargo-deny. The
supervisor is the crate and binary `catalyst-scene-supervisor`
(`services/catalyst/scene-supervisor`).

**Engine hosts.** The controller points the engine at the deployment's services
with the engine's per-service URL overrides (`--<service> <url>`), not
`--base-domain`, which composes legacy host names. Accepting `--gateway` in the
headless engine is a follow-up.

**Insights service.** The insights service is a dcl-one service
([#2789](https://github.com/decentraland/dcl-one/issues/2789)), not the legacy
TypeScript one. It is built in
[#2808](https://github.com/decentraland/dcl-one/pull/2808), whose ADR
(`docs/adr/2026-11-29-scene-insights-server.md`) records its design.

**Pulse scene-listener grant.** The controller signs a grant of realm, scene,
parcels, the engine's session address and expiry with the authoritative key and
delivers it through the mint endpoint and `add-scene`. Pulse verifies it against
`AUTHORITATIVE_SERVER_ADDRESS`, requires the handshake signer to be the granted
session address, and pins the scope for the handshake and every update. The
controller issues grants for 55 minutes; Pulse accepts an `Expiration` at most
60 minutes and 30 s ahead of its clock. A granted listener is always priced
against Pulse's parcel budget, which charges 4 for the realm, so the largest
hosted scene is 4092 parcels by default. An
out-of-scope area of interest is refused at the handshake and clipped (and
counted) on updates. A refused grant closes the session with a new disconnect
reason. The grant travels in a new proto field.
`PULSE_SCENE_LISTENER_WALLETS` stays only as an unscoped development path.
`AUTHORITATIVE_SERVER_ADDRESS` itself stays admitted without a grant, unscoped,
because the shared engines of the legacy multiplayer server use it in production;
that path goes when shared hosting retires.

The channel contracts are in
[multiplayer-hosting-channels.md](../../services/catalyst/docs/comms/multiplayer-hosting-channels.md).

## Consequences

- A scene crash, memory-limit kill or compromise affects one scene. The
  controller can report the reason in that scene's log.
- Start latency includes pod scheduling, and image pull on a new node. The
  engine itself is live within half a second of its container starting; #2779
  measures the rest and decides whether a warm pool is needed.
- Each controller replica keeps its own start window and non-multiplayer
  verdict cache in memory. With two replicas the effective start cap is twice the
  per-replica cap (12 per 60 s), the pod cap can overshoot by a few starts, and a
  restart clears the window and cache. The failure cooldown survives, on the pod.
- A failed pod holds its node resources until its cooldown ends.
- A broken scene with players keeps costing starts, one per cooldown, for as long
  as its room has players; the retry share and the pod cap bound that cost.
- The controller holds both the authoritative key and pod-create rights in the
  scenes namespace. The narrow mint endpoint, the namespace-scoped role and the
  admission policy contain that.
- The mint endpoint replaces the legacy parent-to-engine credential path. A pod
  can ask only for its own scene, and every request is rate limited per pod.
- Every pod is a distinct Pulse and LiveKit participant, so Pulse listener limits
  per address and per identity, and the listener's parcel scope, must hold with
  many pods behind one address
  ([#2785](https://github.com/decentraland/dcl-one/issues/2785)).
- Creator telemetry moves to a store in the cluster; the legacy store is not
  reused. Creators reach it through the insights service's new host.
- Hosting opens to worlds through an allow-list in the controller, widened in
  steps ([#2786](https://github.com/decentraland/dcl-one/issues/2786)).

## Open questions

- **A pinned grant outlives its expiry.** Pulse checks a scene-listener grant when the
  session opens and pins its scope for the whole session, past `Expiration`, and nothing
  revokes it. The exposure is bounded: the grant is bound to a fresh in-memory session key
  generated on each engine start, it reads only the scene's own parcels and sends nothing, and
  the session ends on disconnect or takeover. Whether Pulse should close or re-validate a
  session when its grant expires is not decided.
