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
`--orchestrated` and exactly one scene. Each scene gets its own CPU and memory
limits and its own failure and compromise boundary. A redeploy is a new entity
hash and therefore a new pod; the old one drains.

**Controller.** A controller deployment with two replicas creates and deletes
scene pods. It keeps no state of its own: on start it rebuilds its view from the
scene pods in the cluster, and the deterministic pod name fences two replicas
starting the same scene. It consumes room joins and leaves, reconciles occupancy
against the gatekeeper's `GET /scene-participants` on start and periodically
(the feed is at most once), and stops a pod 60 seconds (configurable) after its
room empties. It carries over the legacy guards: start caps, restart budget with
backoff, failure cooldown, denied world names, the realm-name check against the
entity's own world name and the non-multiplayer verdict cache.

**Credentials stay in the controller.** There is no separate minter service. The
controller holds the authoritative key: it signs the gatekeeper's
`POST /get-server-scene-adapter` for the room adapter and signs the storage and
credits delegations. The LiveKit secret stays with the gatekeeper alone. Scene
pods obtain credentials from a controller mint endpoint that takes no scene
parameter: the caller is authenticated by its pod identity (a projected service
account token), and the controller mints only for the scene it assigned to that
pod. An admission policy pins the scene image and security profile, so a pod
built from another image cannot obtain an identity that mints. If the Pulse
scene-listener grant (below) is chosen, the same endpoint issues it.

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
one node share a kernel, so a kernel-level escape can reach other scenes on that
node, not the authoritative key or platform services. Revisit before hosting
arbitrary creators' scenes.

**Telemetry.** The supervisor exports the scene's logs and stats over OTLP to a
telemetry collector in the cluster. The collector alone holds the store's writer
credentials, overwrites the scene labels on every record from the sending pod's
identity, and enforces the per-scene daily quota centrally. The store is a second
ClickHouse instance in the cluster with the legacy tables and 7-day retention.
The creator insights service runs in the cluster as its own horizontally scalable
deployment with only reader credentials and keeps the legacy contract.

**Sizing placeholder.** Request 256 MiB and 0.25 CPU, limit 512 MiB, until
[#2779](https://github.com/decentraland/dcl-one/issues/2779) measures the
single-scene engine.

**Architecture.** The scene node pool is ARM64, which needs the Linux ARM64
engine build and image ([#2780](https://github.com/decentraland/dcl-one/issues/2780)).

## Open questions

These are proposed and not settled by this record:

- how the controller talks to the Kubernetes API from Rust;
- the supervisor's language and home, and whether the controller is its own
  crate and binary or a role of the `catalyst` binary;
- whether the insights service is a Rust port in dcl-one or the existing service
  deployed in the cluster;
- how the engine is pointed at a dcl-one deployment's hosts, since
  `--base-domain` composes legacy host names;
- how Pulse scopes a scene listener: a controller-signed grant bound to the pod's
  session key, verified against `AUTHORITATIVE_SERVER_ADDRESS`, is one option.

## Consequences

- A scene crash, memory-limit kill or compromise affects one scene. The
  controller can report the reason in that scene's log.
- Start latency includes pod scheduling, and image pull on a new node. #2779
  sets the budget and decides whether a warm pool is needed.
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
