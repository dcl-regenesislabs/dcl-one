# Multiplayer runs one pod per scene

- Status: Accepted
- Date: 2026-11-28

## Context

A scene that declares `authoritativeMultiplayer` needs a server: a headless
engine that runs the scene's code, joins the scene's room as its authority and
reads and writes the scene's storage. Something has to start that engine when
players arrive, give it credentials, renew them and stop it when the room
empties.

Scene code is written by creators and is not trusted. Running every scene in one
shared engine process means a scene that crashes or exhausts memory takes the
others down, no scene can be given its own CPU and memory limits, and a scene
that escapes the runtime sits next to every other scene and next to the process
that holds the signing key.

This decision sets out to achieve:

- **Isolation.** A crash, a memory-limit kill or a compromise of one scene
  affects that scene only.
- **Per-scene limits.** Every scene has its own CPU and memory budget.
- **Key custody.** Scene code never holds, or runs beside, the authoritative
  key. It gets short-lived credentials for its own scene and nothing else.
- **Fast, reliable starts and stops.** A scene starts when its first player
  joins and stops shortly after its last player leaves, including when an event
  is lost or a component restarts.
- **Rollouts without interruptions.** A new engine version never restarts a
  scene that has players.
- **Creator visibility.** Creators can read their scene's logs and runtime
  statistics.
- **Bounded cost.** Nothing runs for an empty room, and the number of running
  scenes is capped.

Production moves to this design in one switchover: there is no period in which
some scenes are hosted by the earlier shared server and others by this one.

## Decision

Each hosted scene runs in its own Kubernetes pod. A separate service, the
multiplayer controller, starts and stops those pods and issues their credentials.

### Components

```mermaid
flowchart LR
  subgraph node["Node services"]
    LK["LiveKit<br/>(self-hosted or Cloud)"]
    GK["Comms gatekeeper<br/>(in the Catalyst node)"]
    NATS[("NATS")]
    PULSE["Pulse"]
    CONTENT["Content and Worlds"]
  end
  subgraph multiplayer["Multiplayer"]
    CTRL["Multiplayer controller<br/>2 replicas"]
    K8S["Kubernetes API"]
  end
  subgraph pod["Scene pod (one per scene)"]
    SUP["Supervisor"]
    ENG["Engine<br/>(scene code)"]
  end
  COL["Telemetry collector"]

  LK -- "webhook: join, leave" --> GK
  GK -- "room events" --> NATS
  NATS --> CTRL
  CTRL -- "room adapter, rosters" --> GK
  CTRL -- "scene entity" --> CONTENT
  CTRL -- "create, delete pods" --> K8S
  K8S -. "schedules" .-> pod
  SUP -- "credentials (pod identity)" --> CTRL
  SUP <-- "control channel" --> ENG
  ENG -- "room" --> LK
  ENG -- "positions" --> PULSE
  SUP -- "logs, stats" --> COL
```

| Component | Role | Holds |
|---|---|---|
| Comms gatekeeper | Turns LiveKit webhooks into room events, mints room adapters, answers strict room rosters | The LiveKit secret |
| Multiplayer controller | Decides which scenes run, creates and deletes pods, issues their credentials | The authoritative key, pod rights in the scenes namespace |
| Supervisor | Sidecar in every scene pod: fetches credentials, drives the engine, exports telemetry | Its pod identity token |
| Engine | Runs the scene's code for exactly one scene | Nothing but what the supervisor hands it |

LiveKit is either the node's own server or LiveKit Cloud. The choice is the
gatekeeper's configuration; nothing else in this design depends on it, because
only the gatekeeper talks to LiveKit's API and every participant connects to the
address in the adapter the gatekeeper mints.

### The controller is its own service

The controller is a separate crate and binary
(`services/catalyst/multiplayer`) with its own deployment. The Catalyst
node, the single process that runs every other backend area, does not link it.
The reasons:

- **Privilege.** The controller holds the authoritative key and the right to
  create and delete pods. The Catalyst node answers the public internet and
  runs dozens of unrelated routes; neither power belongs in that process. The controller's only
  inbound route besides its health and metrics listener is the credentials
  endpoint, reachable only from scene pods.
- **Availability.** Running pods renew credentials every few minutes. A release
  or crash of the Catalyst node must not interrupt that, and a controller
  release must not restart the node's APIs.
- **Deployment shape.** A node can run without Kubernetes; multiplayer cannot.
  Keeping the cluster client out of the Catalyst node keeps that option and
  keeps the Kubernetes dependencies out of its build.

The controller keeps no state of its own. Everything it needs to survive a
restart is on the pods: the scene a pod was assigned, when its room emptied and
when it failed are pod annotations. Two replicas run at once; a pod's name is
derived from its room and scene, so both replicas starting the same scene
produce one pod.

### One pod per scene

A pod is keyed by the scene's room and its entity hash and runs the engine with
exactly one scene. A Genesis City room carries the node's realm name
(`scene:<REALM_NAME>:<hash>`); `main` stays Genesis City's id for the allow
list, storage and the gatekeeper's routes. Each pod has its own CPU and memory
limits (request 384 MiB and 0.25 CPU, limit 512 MiB) and is its own failure and
compromise boundary.

### From a join to a running scene

```mermaid
sequenceDiagram
  autonumber
  participant P as Player
  participant LK as LiveKit
  participant GK as Gatekeeper
  participant N as NATS
  participant C as Controller
  participant K as Kubernetes
  participant S as Supervisor
  participant E as Engine

  P->>LK: joins the scene room
  LK->>GK: webhook participant_joined
  GK->>N: room event (joined)
  N->>C: room event
  C->>C: realm allowed? scene deployed and multiplayer? caps?
  C->>K: create pod (name from room and scene)
  K-->>S: pod starts on the scene node pool
  S->>C: POST credentials (pod identity token)
  C->>K: verify token, read the pod's assignment
  C->>GK: signed request for the room adapter
  GK-->>C: room adapter
  C-->>S: adapter, storage delegation, Pulse grant
  S->>E: add-scene
  E->>LK: joins the room as its authority
  Note over P,E: the scene is live

  P->>LK: last player leaves
  LK->>GK: webhook participant_left
  GK->>N: room event (left)
  N->>C: room event
  C->>GK: strict roster of the room
  GK-->>C: no players
  C->>K: stamp the pod "empty since"
  Note over C: 60 s grace
  C->>GK: strict roster again
  C->>K: delete pod
```

Before creating a pod the controller checks that the realm is on its allow list,
that the scene is the one deployed at that place and declares
`authoritativeMultiplayer`, and that the start and pod caps allow it.

Room events are delivered at most once, so the controller does not depend on
them alone. Every 15 seconds, and on start, it reconciles: it reads the occupied
scene rooms from the gatekeeper and every scene pod from the cluster, starts
what is missing and stops what is empty. The gatekeeper's roster reads are
strict: when LiveKit cannot be read they answer an error, never an empty room,
and the controller never stops a pod on an error.

A redeployed scene has a new entity hash and therefore a new pod. The old pod
stops when the new deployment replaces it.

The time from a join to a live scene is pod scheduling, plus an image pull on a
new node, plus the engine's own start, which is under half a second.

### Failures

While a scene's room has players the controller keeps trying to run it.

- **The engine crashes.** The kubelet restarts the container, spacing restarts up
  to 5 minutes apart. The pod stays and is reported.
- **The pod fails.** A pod that is evicted, cannot start within 5 minutes (image
  pull, scheduling) or whose supervisor reports an unrecoverable error is
  stamped as failed, refused credentials and kept for a 60 second cooldown. Then
  it is deleted and, if the room still has players, started again. The stamp is
  on the pod, so both replicas and a restarted controller honour the cooldown.
- **The pod disappears.** The controller does not watch pods. It notices a pod
  deleted from outside on its next pass, within 15 seconds, or on the next join,
  and starts it again if its room has players.

Each replica allows 6 starts per 60 seconds, of which retries take at most half,
so a failing scene cannot starve fresh joins. A cap of 200 scene pods bounds
cost.

### Security

The design assumes the scene's code is hostile and may take over the engine
process.

**Credentials.** The authoritative key never leaves the controller. A scene pod
gets only short-lived credentials for its own scene:

| Credential | Issued by | Scope | Lifetime |
|---|---|---|---|
| Room adapter | Gatekeeper, on the controller's signed request | The scene's room | LiveKit token |
| Storage delegation | Controller | The scene's storage | 45 minutes |
| Credits delegation | Controller | The scene's credits | 15 minutes |
| Pulse grant | Controller | The scene's realm and parcels, one session key | 55 minutes |

The credentials endpoint
(`POST /internal/multiplayer/v1/credentials`) takes no scene parameter.
The caller proves which pod it is with its Kubernetes service account token, and
the controller issues only for the scene it assigned to that pod when it created
it. Nothing the pod sends can name another scene. Credentials are not revoked
when a pod stops; they expire.

**Inside the pod.** The engine container holds no credentials and no service
account token. The supervisor holds the pod identity token, fetches the
credentials and passes the engine only what it needs over a local control
channel. Scene code runs in a scene host process separate from the engine;
confining that process with Landlock and seccomp is planned and not in place
yet. Both containers
run non-root with a read-only root filesystem, no capabilities and no privilege
escalation.

**What a pod can be.** An admission policy lets only the controller create or
change pods in the scenes namespace, requires images pinned by digest, refuses
ephemeral containers and freezes a pod's images and multiplayer annotations after
creation. The two stamps the controller sets later are the exception: when the
room emptied and, once, when the pod failed. A pod built from any other image, or relabelled as another scene,
cannot exist, so it cannot obtain an identity the credentials endpoint accepts.

**What a pod can reach.** Network policy lets scene pods reach the credentials
endpoint, the telemetry collector and public addresses (LiveKit, Pulse, the
node's public APIs, whatever the scene fetches). They cannot reach the cluster's
services, the private network or the instance metadata endpoint, with one
exception: DNS on port 53 is allowed to any address, until the rule is narrowed
to the cluster's resolver. Scene pods run
on their own tainted node pool; the controller and the node's services never run
there.

**Pulse.** A scene's engine listens to player positions through a grant the
controller signs: realm, parcels, the engine's session address and an expiry.
Pulse verifies the grant against the authoritative address, requires the
handshake to be signed by the granted session address, limits the listener to
the granted parcels on every update and ends the session when the grant expires;
the engine reconnects with a renewed one. Because the authoritative key signed
the grant, Pulse does not price a granted listener against its parcel budget,
exactly as it does not price the authoritative host: the grant's area bounds the
listener's work, so the largest scene hosted is the controller's own limit. The
authoritative address signs grants and still listens itself, unscoped, as the
shared scene host; a pod's engine signs with its own guest wallet and is
admitted only by its grant.

**Telemetry.** Only the collector can write to the telemetry store, and it
overwrites the scene labels on every record from the sending pod's identity, so
a scene cannot write into another scene's logs.

**Accepted limit.** There is no sandboxed container runtime or per-pod virtual
machine yet. Scenes on one node share a kernel, and a kernel-level escape is
root on that node: it reaches the other scenes on the node, the private network
and the node's cloud role. The authoritative key stays out of reach only because
the controller never runs on that pool. Inside a pod, until the scene host is
confined, scene code that escapes its JavaScript runtime has the engine
container's reach: that one scene's credentials and the pod's network policy.
Revisit both before hosting arbitrary creators' scenes.

### Rolling out new engine versions

The controller's configuration names the current engine and supervisor images.

- **New pods** always start with the current pair.
- **Running pods are never restarted for a rollout.** Changing the images does
  not stop a pod or cut its credentials: the controller records the pair on each
  pod when it creates it and keeps serving a pod whose images still match its
  own record. A scene with players keeps running the version it started with.
- **Old pods are replaced as rooms empty.** When a room empties its pod stops,
  and the next join starts a pod with the current pair. A scene that must move
  sooner is moved by deleting its pod; it restarts on the controller's next pass,
on the current pair.

The controller itself rolls like any stateless service: a new replica rebuilds
its view from the pods in the cluster.

### Logging and metrics

Creators need their scene's logs and runtime statistics. This design runs its
own pipeline for them instead of reusing an external store:

```mermaid
flowchart LR
  ENG["Engine"] -- "logs, stats" --> SUP["Supervisor"]
  SUP -- "OTLP" --> COL["Collector"]
  COL -- "insert" --> CH[("ClickHouse<br/>7-day retention")]
  INS["Scene insights server"] -- "read only" --> CH
  CLI["Creator CLI"] -- "signed requests" --> INS
```

The supervisor exports the scene's logs and statistics to a collector in the
cluster. The collector alone holds the store's writer credentials. The store is
a ClickHouse instance in the cluster with 7-day retention. Creators read it
through the scene insights server, a service in this repository that checks the
caller's rights over the scene and holds reader credentials only; its design is
recorded in
[Scene insights server](2026-11-29-scene-insights-server.md). A per-scene daily
quota is not built yet.

The controller and the supervisor also expose Prometheus metrics for operators:
starts, stops and their reasons, failed reads, credential requests and export
failures.

The channel contracts (pod annotations, the credentials endpoint, the control
channel, the grant format, the telemetry attributes) are in
[multiplayer-channels.md](../../services/catalyst/docs/comms/multiplayer-channels.md).
