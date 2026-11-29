# Multiplayer hosting channels

The contracts between the `multiplayer-hosting` controller, the scene pod's supervisor, the
headless engine, Pulse and the telemetry collector. Both sides of a channel build against this
page; a change to a field changes this page in the same change. Design:
[§ Scene host](comms-crate.md#scene-host) and the
[pod-per-scene ADR](../../../../docs/adr/2026-11-28-multiplayer-hosting-pod-per-scene.md).

Pulse's side of the scene-listener grant and the engine's grant commands are built; the other
channels are not yet. Versioning is additive throughout: a consumer ignores
fields it does not know, and a breaking change takes a new version (`v2` route, `v: 2` envelope,
new proto field or new command).

## Scene pod metadata

The controller writes these when it creates a scene pod and never changes them afterwards, except
`room-empty-since`. The supervisor reads them through a downward API volume (it has no cluster API
access). The collector and the controller read them from the cluster API by pod UID.

Pod name: `scene-` followed by the first 40 hex characters of
`sha256(canonical room name + "\n" + entity hash)`. Two replicas that create the same scene get
the same name, and the second create fails with a conflict that the controller treats as success.

Labels (selectable):

| Label | Value |
|---|---|
| `app.kubernetes.io/name` | `scene-pod` |
| `app.kubernetes.io/managed-by` | `multiplayer-hosting` |
| `hosting.decentraland.org/entity-hash` | the scene's entity hash |
| `hosting.decentraland.org/schema` | `1` |

Annotations (all strings):

| Annotation | Value | Read by |
|---|---|---|
| `hosting.decentraland.org/room` | canonical LiveKit room name | controller |
| `hosting.decentraland.org/realm` | the realm name a client reads from that realm's `about`: the world name for a world scene, `main` for Genesis City | supervisor (`add-scene` `realm`), collector |
| `hosting.decentraland.org/scene-key` | the scene key of the legacy telemetry record shape | collector |
| `hosting.decentraland.org/entity-hash` | entity hash (same as the label) | supervisor, collector |
| `hosting.decentraland.org/urn` | `urn:decentraland:entity:<hash>?=&baseUrl=<content>/contents/` | supervisor (`add-scene` `urn`) |
| `hosting.decentraland.org/base-parcel` | `x,y` | collector |
| `hosting.decentraland.org/parcels` | the scene's parcels, `x,y` joined by `;`, from the entity | controller (grant scope) |
| `hosting.decentraland.org/execution-id` | UUID, new for every pod | supervisor, collector |
| `hosting.decentraland.org/room-empty-since` | RFC 3339 time the room emptied, absent while occupied | controller (stop deadline) |

The supervisor uses the annotations only to build `add-scene` and its local logs. Every
credential decision is made by the controller from the pod object, never from what the
supervisor sends.

## Mint endpoint

Supervisor → controller, HTTP on the controller's in-cluster listener (not routed by the public
gateway). Network policy admits only scene pods.

`POST /internal/multiplayer-hosting/mint/v1`

**Authentication.** `Authorization: Bearer <token>`, where the token is the pod's projected
service account token with audience `multiplayer-hosting-mint` and a 10-minute expiry. The kubelet
rotates it, and the supervisor re-reads the file before every request. The controller:

1. validates the token with a TokenReview for that audience and takes the pod name and pod UID
   from the result;
2. loads that pod and checks the namespace, the `managed-by` label, the UID, that the pod is not
   terminating, and that the engine and supervisor images match the pinned digests;
3. reads the scene the controller assigned to that pod from its annotations.

The request names no scene. A token for another audience, a pod not created by the controller or
a stale UID is refused.

**Request** (JSON, at most 4 KiB):

```json
{
  "v": 1,
  "want": ["room-adapter", "storage-delegation", "credits-delegation", "pulse-grant"],
  "engineAddress": "0x0000000000000000000000000000000000000000",
  "engineStart": 0
}
```

- `want`: one or more items; renewals ask only for what is expiring.
- `engineAddress`: the engine's session address from its `starting` event; required with
  `pulse-grant`.
- `engineStart`: the engine container's restart count at the time of the request, from the
  supervisor's own count of engine starts. It must equal the pod status's restart count for the
  engine container, so a credits assignment never outlives an engine incarnation.

**Response** `200` (JSON, at most 64 KiB). Only the fields asked for are present:

```json
{
  "v": 1,
  "sceneId": "<entity hash>",
  "roomAdapter": "livekit:wss://<livekit host>?access_token=<token>",
  "storageDelegation": "<base64 storage delegation v1>",
  "creditsDelegation": { "assignment": "<execution id>:<engineStart>", "delegation": "<base64 credits delegation v1>" },
  "pulseGrant": { "payload": "<grant text>", "signature": "0x<65-byte signature>" }
}
```

- `roomAdapter`: the controller obtains it from the gatekeeper's `POST /get-server-scene-adapter`,
  signed with the authoritative key, for the pod's room.
- `storageDelegation`: the existing world-storage delegation envelope
  (`wallet/src/delegation.rs`: base64 JSON `{ v: 1, ephemeral, scope }`), 60-minute expiry, for
  the pod's world, scene and base parcel.
- `creditsDelegation`: the same envelope with an `Audience: credits` claim, bound to the pod's
  scene. The assignment is current only while the pod and its engine incarnation are.
- `pulseGrant`: see [Pulse scene-listener grant](#pulse-scene-listener-grant).
- `sceneId` lets the supervisor cross-check its downward API annotation; a mismatch is fatal.

Before minting, the controller re-checks that the entity hash is still the active entity for the
scene on the content server (5 s timeout). Each mint is logged with pod UID and kinds, never with
the credential.

**Errors** (JSON `{ "error": "<code>" }`):

| Status | `error` | Supervisor action |
|---|---|---|
| 400 | `bad-request` | fatal: exit 78 |
| 401 | `unauthenticated` (token missing, invalid or for another audience) | re-read the token; retry once, then exit 78 |
| 403 | `not-assigned`, `image-not-pinned`, `terminating` | exit 78 |
| 403 | `stale-engine` | retry up to 5 times, 5 s apart, re-reading the restart count each time and keeping the newer count for the rest of the run; then exit 78 |
| 409 | `superseded` (the entity is no longer active) | send `remove-scene`, exit 0 |
| 429 | `rate-limited`, with `Retry-After` seconds | wait `Retry-After` |
| 503 | `upstream-unavailable`: the TokenReview, the cluster API, the gatekeeper or the content server failed | retry with exponential backoff from 1 s to 30 s, full jitter |

The supervisor gives each request a 10 s deadline. The image check compares the pod's specified
container images with the pinned ones; the digest the runtime actually pulled is left to the
admission policy.

**Supervisor exit codes.** The controller reads them from the supervisor container's last
termination:

| Code | When | Controller |
|---|---|---|
| 0 | `409 superseded`, after `remove-scene` | done; the only clean completion |
| 1 | setup error before the control channel opens | counted restart |
| 75 | `scene-broken` | counted restart |
| 78 | fatal mint refusal, or the engine's `scene-failed` | deletes the pod and starts the failure cooldown |
| 143 | SIGTERM or SIGINT | counted restart |

**Restart budget.** When the engine container's `restartCount` over the pod's lifetime exceeds 6
(`MULTIPLAYER_HOSTING_RESTART_BUDGET`), the controller marks the scene failed, deletes the pod and
starts the failure cooldown. The kubelet's restart backoff spaces the restarts.

**Rate limits.** Per pod UID, in each controller replica: a token bucket of 12 requests, refilled
one every 5 s. Per kind, at most one storage delegation every 30 s and one credits delegation every
25 s. A renewal asked sooner gets the delegation already minted when it still has more than
5 minutes left, otherwise `429`.

## Engine control channel additions

**Bridge.** The engine and supervisor containers share an `emptyDir` holding two FIFOs, `ctl.in`
and `ctl.out`. The engine container runs
`sh -c 'exec headless "$@" <ctl.in >ctl.out'` with its `--orchestrated` arguments, so the
protocol below is unchanged on the engine's stdin and stdout. The supervisor runs as a native
sidecar (an init container that keeps running), creates the FIFOs and opens them once per engine
incarnation; the engine's stdout reaching EOF ends that incarnation. Closing `ctl.in` when the
supervisor exits is EOF on the engine's stdin, and the engine exits.

The existing protocol (`rendering/bevy-explorer/source/src/bin/headless.rs`): one JSON command
per stdin line; control events on stdout as `@bevy-ctl {json}`; scene logs as `@scene-log`;
stats as `@scene-stats`. These additions follow the storage delegation commands.

**`starting` event, new field.** `{"type":"starting","realm":…,"address":"0x…"}`. `address` is the
engine's guest session address, which signs its Pulse auth chain. It is emitted before the engine
reads its first command.

**`add-scene`, new optional fields.**

```json
{
  "type": "add-scene",
  "sceneId": "<hash>", "urn": "<urn>", "realm": "<realm>",
  "adapter": "livekit:wss://…",
  "storageDelegation": "<base64>",
  "creditsAssignment": "<execution id>:<engineStart>",
  "creditsDelegation": "<base64>",
  "pulseGrant": { "payload": "<grant text>", "signature": "0x…" }
}
```

`pulseGrant` is required when the engine runs as a Pulse scene listener with `--orchestrated`.
Without it the engine does not open a listener session and emits
`{"type":"error","scene":…,"error":"pulse grant missing"}`. Re-sending `add-scene` for a running
scene to re-dial its room keeps the credits assignment and grant unless the command carries new ones.

**Credits renewal.** It mirrors storage: the engine emits
`{"type":"credits-delegation-request","scene":"<hash>","assignment":"<id>"}` 5 minutes before
expiry, at most once per 30 s. The supervisor answers
`{"type":"credits-delegation-response","sceneId":"<hash>","assignment":"<id>","delegation":"<base64>"}`.
The engine ignores a response for any other assignment, and it emits `credits-delegation-set` on
acceptance or `error` on a bad envelope, as for storage.

**Pulse grant renewal.** A grant is checked when a Pulse session opens. Before opening a new
listener session (first connect or reconnect) with a grant that expires within 5 minutes, the
engine emits `{"type":"pulse-grant-request","scene":"<hash>"}`. The supervisor answers
`{"type":"pulse-grant-response","sceneId":"<hash>","grant":{"payload":…,"signature":…}}`.
When Pulse refuses a grant (disconnect 20), the engine emits
`{"type":"pulse-grant-rejected","scene":"<hash>"}`, discards the grant and asks for a new one.
A second refusal of a fresh grant is reported as `scene-broken`.

## Pulse scene-listener grant

The scope a scene listener may observe, signed by the authoritative key and bound to one engine
session address. Pulse verifies it and pins it for the session.

**Payload.** UTF-8 text, `\n`-separated lines, in this order, with no trailing newline:

```
Decentraland scene listener grant
Version: 1
Realm: <realm, lowercased>
SceneId: <entity hash>
Session: <engine address, 0x-prefixed lowercase hex>
Parcels: <x,y;x,y;…, the entity's parcels, sorted by x then y>
Expiration: <RFC 3339, UTC>
```

**Signature.** EIP-191 `personal_sign` over the payload bytes by the authoritative key, as
`0x`-prefixed 65-byte hex. Pulse recovers the signer and requires it to equal
`AUTHORITATIVE_SERVER_ADDRESS`. Lifetime: 60 minutes; Pulse allows 30 s of clock skew and
refuses an `Expiration` further ahead than the lifetime.

The controller issues grants with a 55-minute lifetime, under that ceiling with room for
clock skew.

**Binding.** Pulse admits the listener only when the address that signed the handshake's
`auth_chain` equals `Session`. Every pod's engine has its own guest address, so pods never collide
on Pulse's per-signer session key. A grant copied to another pod fails that check.

**Proto.** A new message and field in `library/protocol/proto/decentraland/pulse/pulse_client.proto`:

```proto
message SceneListenerGrant {
  string payload = 1;
  string signature = 2;
}

message SceneListenerHandshakeRequest {
  bytes auth_chain = 1;
  repeated SceneListenerAoi aoi = 2;
  uint32 protocol_features = 4;
  SceneListenerGrant grant = 5;
}
```

Field 3 stays unused.

**Scope rules.**
- Handshake: the AoI must name exactly the grant's realm, and every parcel rectangle must lie
  inside the grant's parcels. Otherwise Pulse refuses the session with disconnect reason 20.
- `SceneListenerUpdate`: rectangles outside the grant are clipped to it; the update is applied
  and `pulse_scene_listener_aoi_clipped_total` counts it; an update clipped to nothing leaves the
  listener observing nothing. The grant pinned at the handshake applies for the whole session, even
  past its expiry.
- `PULSE_SCENE_LISTENER_MAX_PARCELS` still applies.

**Disconnect reason.** `SceneListenerGrantRejected = 20` in `comms::pulse::hardening::DisconnectReason`.
It covers a missing, malformed, expired, wrongly signed or wrongly bound grant, and an
out-of-scope handshake. The engine treats it as terminal for that grant: it never retries with the
same grant, and dials again once a new grant arrives.

**Development path.** `PULSE_SCENE_LISTENER_WALLETS` stays as an unscoped allow-list for local
development: a listed wallet is admitted without a grant. Production deployments leave it
unset, and Pulse logs a warning at startup when it is set.

## Telemetry export

Supervisor → collector, OTLP over HTTP with the protobuf JSON encoding (`/v1/logs`,
`/v1/metrics`). The supervisor authenticates with a second projected service account token
(audience `scene-telemetry`, at most 10 minutes). The collector verifies the token as an OIDC
token (signature against the cluster's issuer keys, audience, expiry), finds the pod by the
request's source address, and requires the token's pod UID to match that pod. It does not call
TokenReview, so a deleted pod's token stays valid until it expires. The collector reads the
annotations above for that pod and overwrites the scene key, realm, base parcel, entity hash and
execution id on every record. Record shape and metric names follow the legacy telemetry schema
(#2787). The per-scene daily quota (lines and bytes, keyed by scene key) is not built yet.
