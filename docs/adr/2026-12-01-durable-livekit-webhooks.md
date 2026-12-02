# Durable LiveKit webhook session ordering

- Status: Accepted
- Date: 2026-12-01

## Context

LiveKit can deliver a participant's join and an older session's leave to different
Catalyst replicas. Process-local ordering cannot prevent that leave from changing
the replacement's voice status or dispatching room cleanup. A process restart
also loses duplicate protection and unfinished downstream delivery.

## Decision

Comms keeps verified webhook receipts, participant ordering and effect progress in
PostgreSQL, using the existing serve pool. A short transaction serializes the
room's event admission and voice SQL transition. New observations become visible
before independent media calls or room-event consumers finish.

Event emission time and physical lifecycle timestamps remain separate facts.
Opaque SIDs and host clocks do not establish session or room order. Replacing a
SID requires positive live participant evidence and an unchanged SQL observation
guard after the read. Store-backed participant inventories cannot supply that
evidence. The operator declares the exact API endpoint in
`LIVEKIT_LIVE_PARTICIPANTS_API_URL` after establishing its live-read capability;
URL matching does not verify the remote configuration. Unknown or ambiguous
evidence keeps the replacement retryable. A modern signed
room SID and an explicitly ACTIVE participant bind the fact to its incarnation.
A legacy event may reuse its established exact participant/incarnation binding;
an unknown binding cannot be recovered from a room inventory snapshot.

An older session's leave cannot change a newer admitted session, dispatch a newly
authorized teardown, or complete SQL cleanup over replacement membership. Room
teardown checks the target room's generation and captured membership stamps;
ordinary participant updates check that participant's session and affected rows.
A token preparation or direct membership update changes the row stamp too.

Each external operation records an attempt before dispatch and releases SQL locks
before calling LiveKit. A later retry rechecks the current session and membership.
An operation authorized before a newer join may still finish externally after it;
PostgreSQL does not cancel or fence an already admitted provider request. Its SQL
finalization remains conditional. A completed provider effect retains its factual
checkpoint and required downstream delivery after later session supersession;
only an unperformed destructive operation needs fresh authorization. The admitted
membership snapshot is immutable:
a changed stamp supersedes the old effect, never grants it authority over a
replacement row. A changed previous-call snapshot can suppress that room's
teardown while the wallet's unchanged captured rows complete their transition.

Participant facts have a separate durable handoff checkpoint. Canonical room
identity is saved once. Admission also saves the exact badge and credit receiver
set selected by that process's independent write switches. Both current and
superseded facts reach those receivers using their existing stable event IDs and
idempotent progress rules. Each acceptance commits against the owned claim and
handoff attempt; losing either cannot acknowledge the owner's write. Retrying on
a differently configured replica preserves the required set and accepted progress.
An unavailable receiver remains pending while another available required receiver
can progress, so complementary replicas can complete the same handoff. Enabling a
receiver later does not add an obligation to an earlier receipt. A successful room
resolution with no applicable fact saves that disposition and requires no consumer
acceptance; a failed resolution remains pending. A failed required effect or
handoff keeps the webhook retryable. Every serve runs
bounded recovery, including replicas with fleet jobs disabled. NATS publication
and the access-log sink retain their best-effort contract. Recovery completion
requires fair retries on replicas that can reach each admitted owner and that
owner's acceptance under its existing retention policy; it does not imply
permanent retention of every consumer receipt.

Completed receipts retain the greatest authenticated JWT deadline observed for
that event ID. Only completed, expired receipts and their effect rows are removed.
Pending work never expires with its original token. Session watermarks survive
receipt cleanup: a participant SID joins once and a reconnect uses a new SID.
Repeating the current SID's join cannot restore a manually removed presenter.
Only one current identity fact is needed: a displaced SID must pass the live
observation path again, and an observation made before replacement cannot pass
the SQL revision check. A candidate's leave invalidates an in-flight observation
even when another SID remains current. A room finish does the same for a candidate
incarnation. No per-reconnection history or timestamp-based tombstone eviction is
required. The current SID's join and left marker remain authoritative.

Admission reserves the exact initial payload bytes and bounded space for all
remaining fixed checkpoints in the same transaction. A full receipt budget
refuses new work while admitted obligations can finish using their reservation;
completion and receipt cleanup release it. The budget never evicts unfinished
work or ordering authority. Durable room, identity and ingress watermarks are retained
independently; their lifetime storage cost must be included in capacity planning.
No provider retry horizon is inferred from a webhook JWT.

Ingress starts and their receipt commit together. An end requires a successful
current provider observation and applies only to the captured streaming-row
version and still-current ingress event. Distinct ingress events in the same
emission second remain independent; event clocks do not impose new causal
ordering. The existing polling repair reconciles missed or late transitions.
A failed provider read is unknown.

## Consequences

The webhook path depends on PostgreSQL for events with lifecycle effects. A
metadata-only room-start exclusion still succeeds without SQL. Routes, room names
and webhook authentication stay unchanged. Presenter storage and complete room
metadata projection remain a separate Comms responsibility.

Migration adds tables and membership stamps without resetting existing rows.
Deployments drain incompatible webhook writers before enabling shared ordering;
older binaries do not participate in its transaction boundaries. Validation must
exercise database races and delayed provider responses. Those checks alone do not
establish a live SFU reconnection result or a deployment throughput envelope.

The supported participant observation path is self-hosted LiveKit with
`api.enable_psrpc_for_get_list_participants: true`: the pinned 1.13.10 server
and development package 1.13.11 route to the live room reader in that mode.
The development launcher sets the server flag and matching application
declaration. External deployments must establish that capability themselves.
The default stored reader and unverified managed endpoints remain unknown and
return retryable unavailability for dependent replacements. `ListRooms` is not
an incarnation authority. This source contract does not establish deployment
readiness or a running-stack result.
