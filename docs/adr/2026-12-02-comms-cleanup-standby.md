# Standby workers for durable Comms cleanup

Status: Accepted

Date: 2026-12-02

A `catalyst serve` deployment assigns its Archipelago connector and Pulse takeover subscriber to one primary. An API replica can separately opt into the PostgreSQL leases for four Comms jobs by setting `COMMS_CLEANUP_STANDBY=true`. These jobs drain ban-removal intents, stream-key cleanup, place removals and expired voice participant or room records. The setting defaults to false. All serving replicas are eligible for the separate SQL-only `comms-webhook-compaction` lease. It requires a session-affine PostgreSQL connection even on a plain API replica. With leases disabled, compaction runs locally on each replica.

Social's separate `private-voice-chat-expiry` job stays on the primary, unless a replica is a [fleet-jobs standby](2026-12-11-fleet-jobs-standby.md), which takes every fleet job lease. During a primary outage, an expired unanswered call no longer rings, but can keep either party busy until the call ends or the primary resumes its sweep.

The primary and each standby use `JOB_LEASES_ENABLED=true`, the same database and lease namespace, session-affine PostgreSQL connections, and the same NATS and LiveKit deployments. Where a deployment sets `ARCHIPELAGO_CONTROL_V4_AUDIENCE`, use that audience on every candidate. Set `VOICE_CHAT_CONNECTION_INTERRUPTED_TTL`, `VOICE_CHAT_INITIAL_CONNECTION_TTL` and `COMMUNITY_VOICE_CHAT_NO_MODERATOR_TTL` consistently so a takeover preserves voice expiry deadlines. The first eligible process to acquire a job's lease runs it. After process loss, an eligible peer can take over once PostgreSQL releases the session lock. Existing row claims and checkpoints govern when the peer can finish an item.

The primary keeps the `comms-room-maintenance` lease for World access reconciliation. Every LiveKit-configured replica runs its own room inventory and metadata recovery. Each process sweeps its own sockets. The place-removal drain has its own `comms-place-removal` lease so a schema-compatible primary that bundles room and place work can acquire `comms-place-maintenance` throughout an upgrade or rollback. The two drains can encounter the same pending event. The worker locks the event before revoking access, commits its cleanup checkpoint with the revocations, and delivers a keyed Social notice before advancing the cursor for that recipient.

Stop the old primary before starting its replacement, even in a fleet with no standby. Upgrade the primary before enabling a standby. Before rolling back to a primary that bundles room and place work, disable the standby. If both versions deliver the same notice, the bundled primary can lose the race to advance the recipient cursor and postpone the remaining notices. Its retry delay starts at 60 seconds and doubles to a maximum of one hour per retry. Access revocations have already committed.

This decision covers work still represented in the database. A voice room can outlive its deleted expiry row, and an ambiguous island removal retains its admission barrier. Both need their own recovery evidence. [Comms deployment and cleanup](../../services/catalyst/docs/comms/comms-crate.md#services-and-how-they-talk)
