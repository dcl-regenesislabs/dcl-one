# Gatekeeper scene room reads

Two gatekeeper routes for the `multiplayer-hosting` controller: a strict roster of one scene
room, and the list of occupied scene rooms. The controller holds no LiveKit secret, so it cannot
read LiveKit itself; the gatekeeper reads it and says so when it cannot. Ownership:
[comms-crate.md](comms-crate.md). Proposed in this package; the owner accepts it at review.

`GET /scene-participants` is unchanged: it still answers an empty room when LiveKit fails,
because Explore's live counts and the presence archive read it that way.

## Why

- **Strict roster.** The controller stops a scene pod when its room has been empty for the grace
  period. With `GET /scene-participants` a LiveKit outage reads as every room emptying, so the
  controller needs an answer that is a roster or an error.
- **Occupied rooms.** The controller learns about rooms from `comms.room_events.v1`, which is
  at most once. A join published while every controller replica is down is never redelivered,
  so reconciliation needs a list of the rooms that have players.

## Authentication

Both routes take a signed fetch (`x-identity-*` headers, crypto-middleware 6.x payload
`get:<path>:<timestamp>:<metadata>`) by the wallet configured as `AUTHORITATIVE_SERVER_ADDRESS`,
the same key and check as `POST /get-server-scene-adapter`. The signed path is the request path
with its mount prefix (`/comms-gatekeeper/...`); the metadata is `{}`. The realm and scene are in
the path, so the signature covers them. Any other signer, an invalid or expired chain, or an
unset `AUTHORITATIVE_SERVER_ADDRESS` is a 401.

The routes live in the gatekeeper router, under the controller's existing gatekeeper base
(`<serve>/comms-gatekeeper`), and need no new secret. They share the adapter route's mount, so
a gateway that forwards `/comms-gatekeeper/*` exposes them too; only the authoritative key can
read them.

## `GET /v1/scene-rooms/{realm}/{sceneId}`

The wallets in the room of scene `sceneId` (the entity hash) in `realm`.

- `realm`: a world name (any case), or a Genesis realm such as `main`.
- The room is the canonical one the host's adapter joins: `w1:...` for a world scene,
  `scene:<realm>:<sceneId>` otherwise. The route does not check that the scene is the active
  deployment; the controller checks that against the content server.

`200`:

```json
{
  "room": "scene:main:bafkrei...",
  "realm": "main",
  "sceneId": "bafkrei...",
  "participants": ["0x..."]
}
```

- `realm` is canonical: a world's lowercase name, or the Genesis realm as given.
- `participants` are distinct lowercase wallets, sorted. The `authoritative-server` identity and
  other non-wallet identities are left out, so a room holding only the server is empty.
- A room that does not exist is empty (`[]`): LiveKit answers `ListParticipants` for it with an
  empty list, and a Twirp `not_found` reads the same way. Any other 404 is an error.

## `GET /v1/scene-rooms`

Every canonical scene room, Genesis or world, that LiveKit counts at least one participant in,
from one LiveKit `ListRooms` call. Lobbies, islands, voice and other rooms are left out.

`200`:

```json
{
  "rooms": [
    { "room": "scene:main:bafkrei...", "realm": "main", "sceneId": "bafkrei...", "numParticipants": 2 }
  ]
}
```

- Sorted by `room`. `realm` and `sceneId` are the path segments of the roster route for that
  room.
- `numParticipants` is LiveKit's `num_participants`: every identity, the authoritative server
  included, as LiveKit last updated it. A listed room is a candidate: before starting a pod, the
  controller reads its strict roster. LiveKit writes the count even at zero, so a room without it
  is a malformed answer (503).
- The list is complete or the answer is a 503; it is never partial.

## Errors

The gatekeeper error envelope, `{"error": "<label or message>", "message"?: "..."}`.

| Status | Body | When | Controller action |
|---|---|---|---|
| 400 | `{"error": "Not a scene room"}` | the realm or scene does not name a canonical scene room | do not retry |
| 401 | `{"error": "Access denied, ..."}` | unsigned, wrong signer, or no authoritative address configured | configuration fault |
| 503 | `{"error": "livekit-unavailable", "message": "LiveKit could not be read"}` | LiveKit unconfigured, unreachable, timed out, any non-2xx answer except a Twirp `not_found` room, or a malformed answer | keep the last known state: do not stamp a room empty, retry next pass |

Each route makes one LiveKit call with the gatekeeper's 5 s admin deadline, the same as the
controller's client timeout; a timeout on either side is an error to the controller, never an
empty room.

## Feasibility

- Outcome: the controller never stops a pod because LiveKit could not be read, and finds an
  occupied scene room it has no pod for within one reconciliation pass.
- LiveKit shape, checked against `livekit-server` 1.13.11 in dev mode: `ListRooms` writes
  `num_participants` (snake case, a number) for every room, `0` included; `ListParticipants` for
  a room that does not exist answers `200 {"participants": []}`.
- Not verified here: how soon `num_participants` follows a join. A room whose count still reads
  `0` is found on the next pass.
- Cost: one LiveKit call per request; no fan-out.
