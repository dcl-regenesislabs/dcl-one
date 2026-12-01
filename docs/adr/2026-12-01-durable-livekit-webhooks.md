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

An older session's leave cannot change a newer admitted session, dispatch a newly
authorized teardown, or complete SQL cleanup over replacement membership. Room
teardown checks the target room's generation and captured membership stamps;
ordinary participant updates check that participant's session and affected rows.
A token preparation or direct membership update changes the row stamp too.

Each external operation records an attempt before dispatch and releases SQL locks
before calling LiveKit. A later retry rechecks the current session and membership.
An operation authorized before a newer join may still finish externally after it;
PostgreSQL does not cancel or fence an already admitted provider request. Its SQL
finalization remains conditional. A changed private-call snapshot is replanned
while its previous plan and attempts remain retained.

Participant facts have a separate durable handoff checkpoint. Canonical room
identity is saved once. Both current and superseded facts reach the enabled badge
and credit receivers; their stable event IDs make a repeated handoff safe. A
failed required effect or handoff keeps the webhook retryable. Every serve runs
bounded recovery, including replicas with fleet jobs disabled. NATS publication
and the access-log sink retain their best-effort contract.

Completed receipts retain the greatest authenticated JWT deadline observed for
that event ID. Only completed, expired receipts and their effect rows are removed.
Pending work never expires with its original token. Session watermarks survive
receipt cleanup: a participant SID joins once and a reconnect uses a new SID.
Repeating the current SID's join cannot restore a manually removed presenter.
Displaced SID facts strictly older than the identity's current timestamp can be
removed, because the current timestamp or SID mismatch already rejects every
observation those facts would reject. Equal-time and newer facts remain.

The retained receipt budget refuses new work instead of evicting unfinished work
or ordering authority. Durable room, identity and ingress watermarks are retained
independently; their lifetime storage cost must be included in capacity planning.
No provider retry horizon is inferred from a webhook JWT.

Ingress starts and their receipt commit together. An end requires a successful
current provider observation and applies only to the captured streaming-row
version and still-current ingress event. A failed provider read is unknown.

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
