# ADR: Fleet job leases carry a fencing generation

- Status: Accepted
- Date: 2026-12-02

## Context

A fleet-wide job runs in one process at a time under a PostgreSQL session advisory lock (`catalyst-jobs`, `Leases`). The lock says who may start a pass. It does not stop a pass that is already running: cancellation is cooperative, a process notices a lost lease session only at its next keeper pass, and many passes run to their end. While that pass finishes, another process can hold the lease and run its own.

Some jobs already fence their writes: the chain index projections compare `shop.chain_cursor.owner_generation` ([chain index cursor ownership](2026-11-20-chain-index-cursor-ownership.md)), the map grid and the snapshot acknowledgement write on the lease session, and Pulse carries its epoch ([Pulse generation fencing](2026-11-16-pulse-generation-fencing.md)). Every other leased job had nothing, and each fence was built per table.

## Decision

- **One generation per lease.** `ops.job_lease_fence` holds one row per lease name in a namespace. Taking a lease raises its `generation` on the session that holds the lock, as part of the acquisition. A lease whose claim fails is not taken and its lock is given back.
- **The check.** A transaction that writes under a lease reads its row `FOR SHARE` as its last statement before `COMMIT` and rolls back unless the generation is its acquisition's (`Fence::check`; `JobContext::check_fence`, which checks nothing in a process without leases).
- **Why a share lock.** The next claim updates that row, so it waits for every transaction that already passed its check, and a check made after the claim reads the new generation. Once a claim committed, no transaction of an older pass that makes the check commits. A compare without the lock would let a transaction read the old generation, lose the race to the claim, and still commit.
- **Where the check goes.** Last, so the row lock is short. A check at the start of a long transaction holds the next acquisition back until it ends or the claim times out (four fifths of the lease keepalive) and is retried.
- **Lock keys.** The row records the name's 32-bit lock key, unique in a namespace. Two processes that ask for two names with one key would otherwise hold one lock under two names; the second to claim is refused.
- **Pulse.** Its lease claims no generation (`Leases::unfenced`): the epoch row is its fence, and its control connection keeps writing that row alone.
- **Existing fences stay.** `owner_generation` also binds a projection to its chain and its quarantine, which a lease generation does not know.

## Consequences

- A leased job adopts the fence by adding the check to each transaction that writes; jobs adopt it one at a time, and a job that has not adopted it is as it was.
- The fence covers database transactions only. An upstream call, a blob write or a deletion cannot be made atomic with the check. Such a job pairs a durable claim on the row it works on with the check on the transaction that records the outcome, and a window between the check and the outside effect remains.
- A pass that can go wrong without a second process (a batch slower than its own claim, a row re-armed under the same key) needs a compare against what it read, not this fence.
- Every acquisition writes one row. A claim waits for checked transactions of the previous holder; an acquisition that times out is retried on the standby poll.
- A binary from before the table neither claims nor checks. The process that runs fleet jobs is stopped before a newer one starts, also for a rollback.
- Rows are never deleted, so a generation never repeats. A point-in-time restore takes the table back with the data it fences.

## Rejected

- **A generation column per job table.** That is the state this replaces: each job needs its own schema and its own claim, and most never got one.
- **Writing on the lease session.** It proves the holder for small control statements, but every job shares that one session, and a slow statement on it delays the keeper for all of them.
- **A session per lease.** About a hundred connections per process that runs fleet jobs.

## Validation

`catalyst-jobs` tests, against PostgreSQL: `a_stale_pass_is_refused_once_its_successor_claimed_the_lease`, `a_claim_waits_for_a_transaction_that_passed_its_check`, `a_lease_whose_claim_times_out_is_not_taken`, `a_leased_body_checks_its_fence_and_an_unleased_one_has_none`, `unfenced_leases_claim_nothing_and_their_fence_accepts_nothing`, and the cross-process half of `a_name_with_the_lock_key_of_another_is_refused_and_leaves_that_lease_whole`.
