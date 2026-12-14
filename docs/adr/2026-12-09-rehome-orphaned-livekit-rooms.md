# ADR: Recover LiveKit rooms left behind by a killed LiveKit server

- Status: Proposed
- Date: 2026-12-09

## Context

LiveKit stores its list of rooms in Redis, shared by all LiveKit servers. Each room is served by
one LiveKit server.

When a LiveKit server is asked to stop while players are connected, it waits for them to leave,
without a time limit. Kubernetes kills it after 30 s. Its rooms stay in the Redis list, but no
server serves them anymore. Asking LiveKit who is in such a room fails with
`503 "no response from servers"` after about 3 s.

LiveKit moves a room to a working server only when someone joins it or calls `CreateRoom` for
it. Before admitting a player to a World, the gatekeeper asks LiveKit who is in the World's rooms,
to enforce the player limit. For a room left behind, that question fails, so the gatekeeper refuses
every player. Nobody joins, so LiveKit never moves the room, and the World stays closed. Its scene
server does not start either, since it starts when a player joins.

## Decision

Every `serve` already checks all LiveKit rooms in the background. When a listed room answers
`503` or not at all within the 2 s per-room limit, the check notes it and keeps reading the other
rooms; any other error ends the check at once, as before. Such a check still fails: it reports
`unanswered` if any room answered `503` and `deadline` otherwise, and either way keeps online
the players it read in the rooms that answered. After the check, the gatekeeper calls
`CreateRoom` with each noted room's name. LiveKit then moves the room to a working server. The
next check gets an answer, and players are admitted again.

`CreateRoom` with only a name does not change an existing room: it keeps its ID, metadata and
timeouts. On a healthy room it does nothing.

A room that closes normally between the list and the question also fails with 503. So just before
repairing, the gatekeeper lists the rooms again and repairs only those still listed with the same
ID. Otherwise it would bring back a room that LiveKit or one of our cleanups had just closed. A
room can still close between that listing and its `CreateRoom`; LiveKit then answers with a new
ID, which the gatekeeper logs and counts.

This does not change room authority. The presenter-authority decision
(`2026-12-01-room-presenter-authority.md`) says passive inventory never creates a missing room to
obtain evidence. Re-homing only repairs rooms LiveKit still lists, and the gatekeeper adopts
nothing from the answer: a room LiveKit re-created with a new ID gains no presenter grants or
metadata from it.

The gatekeeper still refuses players while a room does not answer. It does not treat an unknown
room as empty, because that could let a World go over its player limit.

## Verified

Against LiveKit 1.13.10 and Redis, run locally:

- A server killed after waiting 30 s with a player connected left its room listed, and asking
  who was in it failed with 503.
- `CreateRoom` failed while LiveKit still counted the dead server, and succeeded about 5 s after
  the kill. The room kept its ID and metadata and answered again.
- `CreateRoom` on a room with a connected player changed nothing.

## Consequences

- A World closed by a killed LiveKit server opens again by itself. The check runs every 30 s
  after a good pass, sooner when a room event wakes it, and every 1–5 s while it fails, so the
  room is noted within about 30 s plus one check and re-homed once LiveKit treats the server as
  gone.
- `comms_presence_rehomed_rooms_total{result}` counts each attempt: `ok`, `failed`,
  `not_listed` (closed before the repair) or `sid_changed` (closed during it). A rise after a
  deploy shows LiveKit rooms were left behind. A pass that ends on such a room counts as
  `comms_presence_recovery_passes_total{result="unanswered"}`, where it used to count as
  `source`; alerts on failed passes should include both.
- Limits: at most 64 rooms per check, 3 at a time, within 20 s; later checks handle the rest.
  Only rooms answering `503` reach 64 in one check: a room that does not answer takes the 2 s
  limit, so a check notes about 30 of those. A repair still running when the 20 s end counts as `failed`.
  Only a `503` or a timeout leads to a repair, so rate limiting, auth or malformed answers cost
  nothing extra. If LiveKit lists rooms but answers `503` for all of them, each `serve` makes up
  to 64 extra calls per check, which fail harmlessly.
- This is a safety net. The deployment should also stop LiveKit properly: a second SIGTERM makes
  it disconnect its players, close its rooms and remove them from Redis, so none are left behind.
  The cost is that a room joined again afterwards is a new room, with a new ID and no metadata.
