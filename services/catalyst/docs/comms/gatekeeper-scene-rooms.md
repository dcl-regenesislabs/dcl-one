# Gatekeeper scene room reads

Two gatekeeper routes for the `multiplayer` controller: a strict roster of one scene
room, and the list of occupied scene rooms. The controller holds no LiveKit secret, so it cannot
read LiveKit itself; the gatekeeper reads it and says so when it cannot. Ownership:
[comms-crate.md](comms-crate.md). Proposed in this package; the owner accepts it at review.

`GET /scene-participants` is unchanged: it still answers an empty room when LiveKit fails,
because the presence archive reads it that way.

Explore's live counts (`CommsState::live_participants`) read only rooms one shared `ListRooms`
lists, and are unknown when that listing or a listed room's read fails.

## Why

- **Strict roster.** The controller stops a scene pod when its room has been empty for the grace
  period. With `GET /scene-participants` a LiveKit outage reads as every room emptying, so the
  controller needs an answer that is a roster or an error.
- **Occupied rooms.** The controller learns about rooms from `comms.room_events.v1`, which is
  at most once. A join published while every controller replica is down is never redelivered,
  so reconciliation needs a list of the rooms that have players.

## Genesis City's realm

On these routes Genesis City is always `main`: the roster path's `{realm}` and the `realm` field
of both answers. Its rooms, though, are named with this node's `REALM_NAME` (default `main`), the
realm players read from the node's `/about` and sign: `scene:<REALM_NAME>:<sceneId>`. That one
realm is the only shared realm read or listed. `scene:main:<sceneId>` on a node whose
`REALM_NAME` is `other` is just another realm a player named, and is never read or listed; nor
is `{realm}` = `other` a second name for Genesis City (400). A `REALM_NAME` that cannot name a
Genesis room (world-shaped, with a `:`, or with surrounding whitespace) hosts no Genesis room:
its `main` rosters answer 503 `genesis-not-hosted` and the gatekeeper warns at startup.

## Authentication

Both routes take a signed fetch (`x-identity-*` headers, crypto-middleware 6.x payload
`get:<path>:<timestamp>:<metadata>`) by the wallet configured as `AUTHORITATIVE_SERVER_ADDRESS`,
the same key as `POST /get-server-scene-adapter`. The signed path is the request path with its
mount prefix (`/comms-gatekeeper/...`), without the query; the metadata is `{}`. The realm and scene are in
the path, so the signature covers them, but the payload lowercases the path: a signature also
verifies for the same path in other case. The roster route therefore reads only canonical input
(below), which closes the realm's case variants; a scene id that differs only in case is a
different canonical id, so a captured signature can read that one roster within the signature
window. An invalid, missing or expired chain is a 401, a valid chain by any other wallet a 403,
and an unset `AUTHORITATIVE_SERVER_ADDRESS` a 503 for every caller.

The routes live in the gatekeeper router, under the controller's existing gatekeeper base
(`<serve>/comms-gatekeeper`), and need no new secret. They share the adapter route's mount, so
a gateway that forwards `/comms-gatekeeper/*` exposes them too; only the authoritative key can
read them.

## `GET /v1/scene-rooms/{realm}/{sceneId}`

The wallets in the room of scene `sceneId` (the entity hash) in `realm`.

- Input must already be canonical, otherwise 400, as `POST /get-server-scene-adapter` refuses
  ids that parsing would change. Canonical `main` input on a node whose `REALM_NAME` cannot name
  a Genesis room is a 503 `genesis-not-hosted`: the node's fault, never an empty room.
  - `realm` is `main` (Genesis City) or a world name in lowercase. Other shared realms are refused.
  - `sceneId` has an entity hash's shape: ASCII letters and digits only (`^[A-Za-z0-9]+$`), as
    `Qm...` and `bafy...` hashes are. `POST /get-server-scene-adapter` also mints rooms for ids
    of other shapes (a preview scene's `b64-...`, a world name standing for its active scene);
    those have no roster and are never listed.
- The room is the one the host's adapter joins: `w1:...` for a world scene,
  `scene:<REALM_NAME>:<sceneId>` for Genesis City. The route does not check that the scene is the active deployment; the
  controller checks that against the content server.

`200`:

```json
{
  "room": "scene:main:bafkrei...",
  "realm": "main",
  "sceneId": "bafkrei...",
  "participants": ["0x..."]
}
```

- `realm` and `sceneId` echo the path.
- `participants` are distinct lowercase wallets, sorted. The `authoritative-server` identity and
  other non-wallet identities are left out, so a room holding only the server is empty.
- The route first asks LiveKit's `ListRooms` for the room. LiveKit stores a room before any node
  hosts it and lists it while anyone is in it, so a room it does not list is empty (`[]`) and
  its participants are not read. A failed `ListRooms` is an error, not an empty room.
- A listed room's participants are read with `ListParticipants`. With psrpc participant reads
  on, that read goes to the node hosting the room; for a room no node hosts it waits for the
  psrpc timeout (about 3 s) and answers `503 {"code": "unavailable", "msg": "no response from
  servers"}`, which is an error. This happens for an orphaned room, which LiveKit's store still
  lists after its node stopped without closing it; the gatekeeper logs a warning for it, and
  presence recovery re-homes it ([ADR](../../../../docs/adr/2026-12-09-rehome-orphaned-livekit-rooms.md)), after which its roster answers again.
  `200 {"participants": []}`, and `404 {"code": "not_found", "msg": "requested room does not
  exist"}` from a room closing between the two calls, are empty. Every other non-2xx is an
  error, any other 404 included. A 2xx without the `participants` array, or with a duplicate
  identity, is a malformed answer.

## `GET /v1/scene-rooms?occupied=true`

The filter is required: without exactly `occupied=true` the answer is 400 `occupied-required`.
Every canonical Genesis City (`scene:<REALM_NAME>:...`) or world scene room that LiveKit counts at least
one participant in, from one LiveKit `ListRooms` call. A player chooses the realm a Genesis scene
token names, so rooms of other shared realms are left out, as are rooms whose names the roster
route would refuse, lobbies, islands, voice and other rooms.

`200`:

```json
{
  "rooms": [
    { "room": "scene:main:bafkrei...", "realm": "main", "sceneId": "bafkrei...", "numParticipants": 2 }
  ]
}
```

- Sorted by `room`. `realm` and `sceneId` are the path segments of the roster route for that
  room: `main` for a Genesis City room whatever `REALM_NAME` is.
- `numParticipants` is LiveKit's `num_participants`: every identity, the authoritative server
  included, as LiveKit last updated it. A listed room is a candidate: before starting a pod, the
  controller reads its strict roster. A room without the count reads as `0` (proto3's default) and
  is left out; the list only finds rooms to start, so this can delay a start, never cause a stop.
- The list is complete or the answer is a 503; it is never partial. A 2xx without the `rooms`
  array is a malformed answer.

## Errors

The gatekeeper error envelope, `{"error": "<label or message>", "message"?: "..."}`.

| Status | Body | When | Controller action |
|---|---|---|---|
| 400 | `{"error": "Not a scene room"}` | the realm or scene is malformed (not canonical) | do not retry |
| 400 | `{"error": "occupied-required", "message": "..."}` | the list without `occupied=true` | fix the request |
| 401 | `{"error": "Access denied, invalid signed-fetch request"}` | unsigned, or an invalid or expired chain | configuration fault |
| 403 | `{"error": "Access denied, invalid server public key"}` | a valid chain by a wallet other than `AUTHORITATIVE_SERVER_ADDRESS` | configuration fault |
| 503 | `{"error": "authority-not-configured", "message": "..."}` | `AUTHORITATIVE_SERVER_ADDRESS` unset | keep the last known state |
| 503 | `{"error": "genesis-not-hosted", "message": "..."}` | a canonical `main` roster on a node whose `REALM_NAME` cannot name a Genesis room (logged at startup) | keep the last known state |
| 503 | `{"error": "livekit-unavailable", "message": "LiveKit could not be read"}` | LiveKit unconfigured, unreachable, timed out, a non-2xx answer (except the roster's closing-room 404, which is empty), a listed room no node answers for, or a malformed answer | keep the last known state: do not stamp a room empty, retry next pass |

Every 503 carries `Retry-After: 1`.

The list makes one LiveKit call, and the roster one or two (`ListRooms`, then
`ListParticipants` for a listed room), each under the gatekeeper's 5 s admin deadline. The
controller's 5 s client timeout covers the whole request, so it usually fires first; either
way the controller gets an error, never an empty room.

Both `200` answers carry `Cache-Control: no-store`: a stored roster would read a room as it no
longer is.

## Feasibility

- Outcome: the controller never stops a pod because LiveKit could not be read, and finds an
  occupied scene room it has no pod for within one reconciliation pass.
- LiveKit shape, checked against `livekit-server` 1.13.11 in dev mode (LiveKit Cloud is still to
  be probed before production: `ListRooms` with an empty room, `ListParticipants` for a missing
  and for an empty room): `ListRooms` writes
  `num_participants` (snake case, a number) for every room, `0` included; `ListParticipants` for
  a room that does not exist answers `200 {"participants": []}`; with no rooms, `ListRooms`
  answers `200 {"rooms": []}`. With `api.enable_psrpc_for_get_list_participants: true`
  (livekit-server 1.13.10 with Redis), `ListParticipants` for a room no node hosts answers 503
  `unavailable` after about 3 s, a hosted empty room `200 {"participants": []}`, and `ListRooms`
  lists a room a participant created while it is occupied.
- Not verified here: how soon `num_participants` follows a join. A room whose count still reads
  `0` is found on the next pass.
- Cost: one LiveKit call per list request, at most two per roster request; no fan-out.
- Bound: the filter bounds what the list answers, not what LiveKit sends. `ListRooms` has no
  pagination and returns every room, including rooms of realms players name, so a LiveKit
  answer over the 8 MiB admin limit makes the list a 503 until rooms close.
