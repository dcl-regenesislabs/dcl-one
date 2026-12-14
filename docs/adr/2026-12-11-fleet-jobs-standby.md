# A standby for the fleet jobs

Status: Accepted

Date: 2026-12-11

`FLEET_JOBS_ENABLED=true` marks one `catalyst serve` as the primary. It means two things: the process runs the fleet-wide jobs, and it holds the Archipelago connector sockets, the Cast presenter's sessions and the island subscriber. The jobs are leased in PostgreSQL and can move between processes. The connector role is process memory and cannot. With one flag for both, the jobs stop whenever the primary is down: sync, the mirrors, the chain indexers, settlement, notifications and the prunes wait for it to return.

An API replica (`FLEET_JOBS_ENABLED=false`) can now set `FLEET_JOBS_STANDBY=true`. It contends for every fleet job lease and runs the jobs it holds, with the sync pool the `sync` lease needs. It is not a connector primary: it mounts no `/ws`, `/ws/v4`, socket-reading connector route or `/cast-presenter-service`, and runs no island subscriber. The setting defaults to false, so a replica that omits it stays a plain replica. `catalyst index` has no standby role: it runs its fleet jobs by `FLEET_JOBS_ENABLED` alone.

`serve` refuses to start with `FLEET_JOBS_STANDBY=true` when `FLEET_JOBS_ENABLED=true`, when `JOB_LEASES_ENABLED=false` (without leases every eligible job runs unconditionally, so each would run in both processes), without `NATS_URL`, or without LiveKit credentials and an HTTP(S) LiveKit API host. A standby without LiveKit could hold the Comms cleanup leases and do none of their LiveKit work: expired voice rows would be deleted with their rooms left open, and banned wallets would stay in rooms.

The setting includes what `COMMS_CLEANUP_STANDBY` grants. That narrower setting stays for a replica that should take only the four Comms cleanup leases. Social's `private-voice-chat-expiry` job, which [the cleanup standby](2026-12-02-comms-cleanup-standby.md) leaves on the primary, moves to a fleet-jobs standby with the rest.

## What the operator keeps equal

A job that takes its lease on the standby runs with the standby's configuration. Nothing compares the two processes. A standby that lacks a key either never contends for a job (the broker reconcile without the NAMEs signer) or holds the lease and does less (settlement queues revocations it cannot send without the revoker key; deliveries stay pending without the email provider). Give the standby the primary's settings, key files, storage mounts and baker, and the capacity to run every job at once.

## How leases move

Whichever process asks first holds each lease. A lease moves when its holder's process or lease session ends, or when a leased body fails, and does not move back. After a primary restart the standby keeps what it took, so a split between the two is the normal state. No job reads another job's memory; jobs hand work to each other through the database.

A process that is stopped ends its session and its locks are free at once: no pass overlaps. A holder that is alive but lost its lease session notices within about two keepalives and finishes the pass in flight while the successor starts. The fence in `ops.job_lease_fence` refuses the stale commit of every pass that checks it; the others rely on compare-and-set transitions, keyed receipts or idempotent deletes, as [DATABASE.md](../../DATABASE.md) describes per job. This exposure exists today for a `serve` and a `catalyst index` on one namespace. The standby extends it to every job `serve` runs.

## Rollout

Both processes run the same build while both can hold leases. To replace the build: stop the standby, replace the primary (stop, then start), start the standby. Disable the standby before a rollback. A procedure that relies on `FLEET_JOBS_ENABLED=false` to keep jobs stopped must also keep `FLEET_JOBS_STANDBY` unset.

## Not decided here

The connector role still belongs to one configured process, and "stop the primary before its successor starts" still holds for it. A standby keeps the jobs running through a primary outage; players lose `/ws` until the primary returns.
