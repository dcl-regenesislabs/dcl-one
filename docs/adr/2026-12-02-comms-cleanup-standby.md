# Standby workers for durable Comms cleanup

A `catalyst serve` deployment assigns its Archipelago connector and Pulse takeover subscriber to one primary. An API replica can separately opt into the PostgreSQL leases for four Comms jobs by setting `COMMS_CLEANUP_STANDBY=true`. These jobs drain ban-removal intents, stream-key cleanup, place removals and voice expiry. The setting defaults to false.

Cleanup candidates share the primary’s database, lease namespace, NATS deployment and LiveKit deployment. They require enabled job leases and session-affine PostgreSQL connections. The first eligible process to acquire a job's lease runs it. After process loss, an eligible peer can take over once PostgreSQL releases the session lock. Existing row claims and checkpoints govern when the peer can finish an item.

Keep World access reconciliation and room metadata refresh under a separate primary-owned lease. Keep each socket sweep with the process that owns the sockets. Deploy the primary with the split jobs before enabling standbys. Disable standbys before rolling back to a primary that runs place and room maintenance together.

This decision covers work still represented in the database. A voice room can outlive its deleted expiry row, and an ambiguous island removal retains its admission barrier. Both need their own recovery evidence. [Comms deployment and cleanup](../../services/catalyst/docs/comms/comms-crate.md#services-and-how-they-talk)
