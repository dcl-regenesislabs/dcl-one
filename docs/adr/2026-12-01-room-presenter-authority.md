# Room presenter authority and metadata recovery

Status: accepted

## Decision

Comms stores presenter authority in PostgreSQL, scoped to the LiveKit room name
and SID. Presenter order and identity spelling are retained. Existing ban and
admin relations remain authoritative for those fields. Room metadata is a
projection of those facts, with unrelated fields preserved from a successful
LiveKit observation.

`gatekeeper::room_metadata` owns the normalized presenter rows and per-room
projection progress. Manual edits commit their desired change before the bounded
synchronous projection attempt. A failed attempt returns an error and leaves
repair work durable. Repeating the edit is safe. SQL and provider failures do not
supply an empty authority set.

Every serve runs metadata recovery independently of fleet job leases. Due work
and rotating room inventory checks include apparently successful projections:
a delayed older provider request can overwrite an acknowledged newer request.
The worker claims a room in a short SQL transaction, releases that transaction
before provider I/O, and checkpoints only its own claim and observed incarnation.
The complete owned projection includes presenters and the applicable current
scene admins and bans. Retired scene rooms retain their existing bans-only policy
for moderation fields. Presenter-only rooms remain recoverable.

LiveKit updates room metadata by name without an expected SID or revision. SID
checks around the request and cooperative SQL claims cannot fence a request
already executing at the provider. Recurring readback restores the current
projection after conflicting old requests settle; it does not promise an
observer will never see stale metadata. Unrelated third-party writers need an
explicit field-ownership agreement.

## Grant lifetime and webhook ordering

On first adoption of an existing room, Comms initializes SQL presenter facts from
that room's observed metadata. Adoption is serialized and conditional on the SQL
incarnation observed before the provider lookup. Grants survive a serve restart
within the same LiveKit room SID. A positively observed successor SID discards
its predecessor's grants and starts without presenters, even if a delayed old
metadata write copied the old array into it.

Manual edits remember the admitted participant session and event under the same
SQL room lock used by webhook admission. Demotion also retains a positively
observed current provider participant SID, checked within matching room SID
observations. This covers a participant whose join webhook has not yet arrived;
the observation is not atomic with autonomous later provider joins. An unfinished original join cannot undo
a later demotion. A different physical participant SID may regain an eligible
grant. Admin promotion initiated by token admission captures the identity's edit
revision before its deferred authority lookup; a later manual edit wins. Failed
or unprivileged lookups create no presenter grant.

A legacy webhook without room SID does not acquire incarnation authority from
whichever room happens to exist now. A legacy join verifies its participant SID
in the observed room and stores that binding on the presenter fact. A legacy
leave can remove only a fact already bound to that exact participant SID and
incarnation. Positive absence or missing exact grant ownership supersedes the
matching effect attempt; provider uncertainty retains work for retry. Neither
path treats an empty SID or the latest unrelated room observation as evidence.

Streamer pruning retains connected streamers. Idle expired tokens are removed
first, followed by the oldest idle entries when needed for the existing nominal
32-entry limit. This limit never evicts a connected streamer merely to fit.

## Cast commands

The private cast-bot `ready` message includes the SID of the room it actually
joined. Serve binds the session to that SID. Each recognizable presentation
command checks current SQL presenter membership through the existing `Rooms`
interface, with a three-second outer deadline and without holding the session
mutex during I/O. Unknown authority refuses the command. The bot's metadata
filter remains an early traffic filter, so projection lag can delay a new grant
but cannot authorize a demoted presenter in serve. A command authorized before a
later demotion may finish.

## Deployment and validation

Drain incompatible metadata writers before activating the SQL authority path.
Initial adoption cannot recover presenter entries already lost before the
upgrade. Upgrade serve and cast-bot together: a bot omitting its room SID cannot
establish command authority. No new service, pool, public route or client packet
is introduced.

SQL races, restart recovery, room recreation, legacy webhook evidence, delayed
provider writes and stale-metadata command tests are required acceptance checks.
Fake provider tests establish application behavior, not a live SFU result.
Production propagation latency and complete-pass age depend on room population,
provider latency and serving replica count; a wake interval is not an enforcement
deadline.
