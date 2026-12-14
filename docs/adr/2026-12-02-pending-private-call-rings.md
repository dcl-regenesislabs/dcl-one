# Recover unanswered private calls on open Social subscriptions

Status: Accepted

Date: 2026-12-03

## Decision

A short broker interruption can hide a private call from a recipient whose Social socket stays open. When a replica regains its established Social subscription, it checks its local subscribers for pending calls and sends one catch-up hint on the existing Social subject. Peers receiving that hint check their own subscribers. This covers a caller's replica reconnecting while the recipient's link stayed up. Replicas coalesce concurrent hints.

If the publisher rejects the hint locally, Social retries once after a one-second cooldown within the call lifetime. If submission may already have reached the broker, Social ends that announcement to avoid asking every replica to scan again.

RPC and JSON deliver the original call ID and caller. Live delivery uses the ordinary socket path. A recovered ring checks the recipient, pending state and configured lifetime in PostgreSQL at transport handoff. An answered, rejected, ended or expired call is ineligible for recovery. Each open private subscription suppresses duplicate requests in its queue and remembers the 16 most recent call IDs it accepted for delivery or saw reach a terminal state. Explorer's incoming-call lookup on socket reconnect also checks the configured lifetime. Both recovery and the lookup suppress the call if either party has blocked the other.

After the recipient answers, the caller receives its room credentials in the existing accepted update and the recipient receives theirs in the RPC response. The catch-up hint carries no credentials. Broker outages after initial readiness leave sockets open.

`PRIVATE_VOICE_CHAT_EXPIRATION_TIME` sets the lifetime of an unanswered call in milliseconds. The default is 60,000. Zero expires the call immediately, and startup rejects negative values. The RPC writer allows a queued recovery up to this lifetime. Its final database check uses the call's original creation time. The subscription remembers the call ID when that check succeeds. An interruption between the check and the socket write can still cost the ring. A fresh subscription has its own delivery history.

## Consequences

Idle subscriptions generate no polling queries. A pending catch-up can wait for local subscription readiness within the call lifetime. Its database work shares a bounded portion of the existing SQL pool. Older replicas ignore the new hint during a rolling upgrade. A missed hint, a busy database, a slow socket or another disconnect can leave a call unanswered until expiry. The caller can hang up and redial. Delivery of a later acceptance still requires the caller's connection.

The delivery check skips a call row locked by another transaction. If that transaction leaves the call pending, a later catch-up can offer it again before expiry. Without another catch-up, the caller may need to redial. The guard counts a skipped row under `not_pending` because its query returns no row for either contention or absence. See the [private voice workload](../../DATABASE.md#private-voice-pending-and-media-workload) for the read and delivery bounds.
