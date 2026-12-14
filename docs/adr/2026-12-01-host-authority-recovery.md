# Recover scene-host authority across replicas

Status: accepted

## Context

World permission edits reach local scene-host callbacks, while another host can
retain its client indefinitely when optional scene maintenance is disabled.
An old shared-secret grant also survives a missed secret rotation. Room events
received over NATS currently update optional topology without invalidating the
replica's occupancy observation.

## Decision

Every host runs bounded, fair admission recovery independently of optional scene
maintenance and fleet jobs. World admissions retain the access revision read on
both sides of the policy check. A changed revision refuses that admission attempt;
recovery does not carry a secret grant across revisions. Existing clients remain
connected while authority is unknown; new admission remains fail-closed.

Worlds reads Social's retained world-access revision without claiming or deleting
Comms retry work. An additive trigger covers actual access-type, secret-hash and
NFT changes made by supported SQL, mirror and import paths. Unrelated settings do
not invalidate secret grants. A delayed callback rechecks current policy and the
captured connection revision, rather than unconditionally voiding a fresh grant.

Root `serve_authority` owns one subscription on each configured serve to the existing
`new_deployment` and `world_authority` channels; the leased `abgen-conversion` job
holds a second, on the serve that holds its lease, as a wake-up for its own reconcile.
Each holds one connection of the serve pool. The root subscription's callbacks only coalesce bounded local work:
Comms retains its lease for stream-key effects and Worlds wakes its host loop.
Recognized world hints retain their world name. The host coalesces pending work
only for currently hosted worlds, retaining per-world cursors across repeated
hints. At most 32 of a pass's 64 clients come from this targeted work; the global
cursor still visits at least 32 positions, deduplicating overlapping selections.
Both cursors advance on errors. Subscription and lease acquisition request
complete reconciliation. A pool with only one slot uses mandatory polling instead
of dedicating its only connection to LISTEN. No new pool, service, room name or public route is introduced.

Recognized room join/leave events invalidate local occupancy before the optional
topology update. Existing generation checks prevent an earlier read from restoring
a valid stale observation; expiry and complete reads recover missed events.

## Consequences

A host decision adds two indexed revision reads to existing policy work. Batches,
concurrency and minimum spacing bound work admission, but the one-second normal
wake is not a complete-pass deadline. Latency depends on connected clients and
available authority. Subscription cost grows by one checkout per configured
process with a pool of at least two slots. PostgreSQL notifications remain hints.

The change repairs cross-replica observation and permission recovery. It does not
disconnect existing clients while all authority remains unavailable. Concurrent
token mints follow the [World capacity decision](2026-12-03-world-player-capacity.md).
Room metadata authority and presenter projection are separate work.

Deploy the additive schema before starting updated hosts. Older hosts still lack
mandatory revision-aware recovery, so all hosting replicas must be updated for
the fleet outcome. Migration preserves existing worlds, access cutoffs and retry
work; no database reset is required.
