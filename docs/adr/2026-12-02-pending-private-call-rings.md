# Recover unanswered private calls on open Social subscriptions

Status: Accepted

Date: 2026-12-02

## Decision

A callee with an open private-voice subscription can receive an unanswered call after a broker interruption. Each serving replica reconciles its own subscribed wallets against the pending calls in PostgreSQL while its NATS subscription is ready. This also covers a failure confined to the publishing replica. The recipient may hear the ring before the publisher reconnects. A recipient whose subscription closes during a lookup discards that result.

RPC and JSON deliver the original call ID and caller through their existing requested update. The replica confirms each requested ring against PostgreSQL at delivery, including a live request received before the first reconciliation pass. An ended, rejected, accepted or expired call stays silent. The ordinary call lifetime bounds recovery, including when a slow client leaves a candidate queued. Each live private subscription can receive its own ring.

The existing NATS fanout carries other Social mutations with transient, at-most-once delivery. A broker outage after initial readiness leaves sockets open. Recovery reads pending call identity and age. Only the normal acceptance path issues private-call credentials.

## Consequences

Each serving replica shares a bounded portion of its existing SQL pool between reading pages of local private subscriptions and confirming individual requests. A busy or unavailable database defers the ring for another pass. A subscription holds at most one candidate while it waits for its writer. Single-process service with the broker disabled keeps direct local delivery. A longer outage, unavailable database or backpressure can exhaust the remaining call lifetime. A disconnected callee still uses the existing incoming-call lookup when the Social client reconnects.

See the [private voice workload](../../DATABASE.md#private-voice-pending-and-media-workload) for the read and delivery bounds.
