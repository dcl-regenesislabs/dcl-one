# ADR: Shared runtime for Catalyst chain indexers

- Status: Proposed
- Date: 2026-12-13

## Decision

**Share the rules for bounded chain reads. Give each projection its own
authority to commit and publish.** A projection is one writer's view of a
chain, such as Committee membership on Polygon. Two projections can use
the same response and still finish at different heights.

The [indexer handbook](2026-12-12-catalyst-chain-indexers.md) covers adding
a writer, testing recovery and diagnosing a stalled publication. This record
explains which responsibilities belong together and where to draw the boundary
when moving another writer.

## Why this boundary

An empty log response can prove that a range was scanned. It cannot tell
Builder whether a wallet is a committee member, or establish whether an
estate operator can deploy a scene. Those decisions depend on the chain,
the history covered, the state derived from it and the age of the evidence.
A single shared cursor would let one successful writer hide another's failure.

The opposite approach, duplicating scan and retry rules in every writer,
makes it easy for a fallback to overspend or for a shortened response to
skip blocks. Put those reusable policies in the existing
[`catalyst-chain-index` crate](../../services/catalyst/chain-index/src/runtime/mod.rs).
Keep domain tables, lock ordering and reader decisions with their owners.

## Components and ownership

The arrows show who starts work, uses a policy or accesses data. Both
database boxes represent tables in the same PostgreSQL database.

```mermaid
flowchart TB
    Root["catalyst index"] --> Shop["Shop supervisor per network"]
    Root --> Land["LAND leased periodic job"]
    Shop --> Walker["Shop walker and projection adapters"]
    Shop --> Slots["Runtime scheduling slots"]
    Walker --> Policy["Runtime ranges and budgets"]
    Land --> Policy
    Walker --> Source["LogSource"]
    Land --> RPC["RPC transport"]
    Source --> RPC
    Walker --> ShopDB[("Shop events, cursors and projections")]
    Land --> LandDB[("LAND events, cursor and rights")]
    Readers["Shop and Builder readers"] --> ShopDB
    Authority["LAND authorization and public readers"] --> LandDB
```

- The [index process](../../services/catalyst/src/index.rs) assembles the
  services. [Fleet eligibility](2026-12-11-fleet-jobs-standby.md) determines
  which processes can run them. Reader processes can use a publication
  produced by another process.
- The [Shop supervisor](../../services/catalyst/shop/src/market/chain_jobs.rs)
  owns lease acquisition, dispatch, retries and endpoint cooldowns. Each
  acquisition gets a fresh projection instance. A group can share reads
  only for compatible sources, checkpoints and filters. Membership grants
  no authority over a peer's cursor.
- The [Shop walker](../../services/catalyst/shop/src/market/chain_walk.rs)
  checks chain identity, verifies the branch, runs projection hooks and
  coordinates PostgreSQL transactions. The [group walker](../../services/catalyst/shop/src/market/chain_group.rs)
  routes each member's logs and commits in a fixed order.
- [LAND](../../services/catalyst/land-authz/src/indexer.rs) uses its own
  leased job, registry identities, checkpoint recovery, timestamp repair and
  rights fold. It consumes the same range and budget primitives as Shop.
  Its scheduler and authorization SQL stay in LAND.
- [Shared RPC](2026-11-13-shared-chain-rpc.md) handles provider calls.
  Shop can also use its configured Portal admission or shadow path. A shadow
  comparison cannot advance the writer. Mirrors, derived jobs and financial
  settlement retain separate schedules and replay rules.

## Interfaces in the implementation

| Boundary | Contract | Invariant |
| --- | --- | --- |
| Registration | [`Registration::expected` and `bind`](../../services/catalyst/shop/src/market/chain_jobs/registration.rs) | Monitoring can retain a missing source. Execution needs a bound source, lease name and factory. |
| Scheduling | [`Slot` and `IdleCadence`](../../services/catalyst/chain-index/src/runtime/schedule.rs) | A fallback spends its remaining budget. A new lease discards the old checkpoint and fallback state. |
| Read admission | [`Budget` and `ScanRange`](../../services/catalyst/chain-index/src/runtime/scan.rs) | Shop allows a first paid read for progress. LAND applies a strict remaining allowance. A returned prefix must end inside the requested inclusive range. |
| Source | [`LogSource`](../../services/catalyst/chain-index/src/logs.rs) | The Shop walker validates headers, timestamps and coverage before offering a window to a writer. A network label such as `matic` alone cannot distinguish Polygon from Amoy. |
| Projection | [`ChainIndex`](../../services/catalyst/shop/src/market/chain_walk.rs) | The writer defines filters, capture, extra coverage, rewind, fold, publication and repair. `walks_alone` controls sharing. `holds_fold` controls whether the fold can run. |
| Commit | `commit_window` and `CommitReceipt` | A receipt reports committed height, input logs and written rows only after commit. The durable cursor and hash remain the source of truth after restart. |

Logical budget charges and physical HTTP attempts answer different
questions. A grouped read can debit several logical budgets while sending
one request. The [metrics guide](../../METRICS.md) describes sender attribution.
Provider prices and billable units require separate evidence.

## A Shop pass

The diagram follows a successful pass for one member. The commit step
includes the [ownership fence and lock order](2026-11-20-chain-index-cursor-ownership.md)
required by that projection. Fold work can span multiple transactions.

```mermaid
sequenceDiagram
    participant S as Supervisor
    participant W as Shop walker
    participant R as Chain source
    participant P as Projection
    participant D as PostgreSQL
    S->>W: Dispatch under the current lease
    W->>D: Load bound cursor and ownership
    W->>R: Check chain, stored hash and safe target
    loop While work is admitted
        W->>P: Plan filters from committed progress
        W->>R: Request a bounded range
        R-->>W: Return logs and header for a prefix
        W->>W: Verify prefix, timestamps and branch
        W->>P: Write events and coverage in the cursor transaction
        W->>D: Commit fenced rows, cursor and checkpoint together
        D-->>W: Commit acknowledged
    end
    W->>P: Fold through committed progress
    W->>D: Record or verify fold progress under ownership
    W->>R: Observe heads after the fold
    alt Eligible for publication
        W->>D: Publish cursor and any required domain state atomically
        W->>P: Run post-commit hooks after successful publication
    else Ineligible
        W->>D: Apply the projection's withdrawal rules
    end
    W-->>S: Report progress and remaining work
```

The Shop cursor records three distinct facts. `last_block` and
`last_block_hash` identify the scanned history. `fold_through` records
processing progress. `folded_block` and `folded_at` identify a publication
whose eligibility the reader must check in the same snapshot as its data.
The lease controls who runs. The cursor's `owner_generation` fences writes
that outlive that lease.

A pass can yield before reaching its target. The next range starts after
the last durable block. A failed head read after the fold ends the pass
without a new publication decision. A fold that writes unsafe intermediate
state must withdraw the old publication in its own transaction. A catalogue
veto rolls back the attempted publication and its accompanying writes.

### Example of independent recovery

Suppose two compatible writers have committed block 100. A request for
101 through 120 proves only 101 through 108. Even if B has no matching
logs, B still needs its own fenced commit to claim that coverage.

```mermaid
sequenceDiagram
    participant G as Group walker
    participant R as Chain source
    participant A as Writer A
    participant B as Writer B
    participant D as PostgreSQL
    G->>R: Request blocks 101 through 120
    R-->>G: Return prefix through 108
    G->>G: Verify prefix through 108
    G->>A: Deliver matching events
    A->>D: Commit events and cursor at 108
    D-->>A: Success
    G->>B: Deliver empty event set
    B->>D: Attempt cursor advance to 108
    D-->>B: Ownership fence fails
    Note over A,B: A retains 108 and B must reload durable state
    B->>D: New owner reads cursor and hash
    D-->>B: Still at 100 in this example
    B->>R: Revalidate the branch before resuming at 101
```

Lease loss cancels participating work. A completed transaction survives
cancellation. If acknowledgement is lost, reload durable state before
choosing the next range. On a branch mismatch, reconcile the checkpoint
and undo dependent state before extending the history. Follow the domain's
rebuild or quarantine policy if no trusted prefix remains.

The [post-fold coordinator](../../services/catalyst/shop/src/market/chain_walk/post_fold.rs)
shares a head observation only among closes ready before dispatch. A late
fold needs a fresh read. Each projection applies its own lag and publication
checks. Sharing a response therefore creates neither a group transaction
nor a simultaneous publication guarantee.

## Choosing the domain boundary

**Committee.** [MemberSet](../../services/catalyst/shop/src/market/committee_index.rs)
implements `StoredEvent`. The [event adapter](../../services/catalyst/shop/src/market/event_index.rs)
provides `EventIndex<E>`, which implements `EventProjection` and receives the
shared `ChainIndex` implementation. The deployment binds the same payload
type to different chains. For example, the Polygon writer declares the
following binding.

```rust
pub type CommitteeIndex = EventIndex<MemberSet>;

pub const POLYGON: CommitteeIndex = CommitteeIndex::new(
    137,
    crate::chain_index::committee_index::POLYGON_CONTRACTS,
    15_202_000,
);
```

The [reader](../../services/catalyst/chain-index/src/committee_index.rs)
takes the latest event per wallet through the published block. If an event
at a later height revokes a published grant, it becomes visible only when the
reader can use the new publication. An unavailable publication and a
published empty membership have different meanings.

**MANA and the registry.** Implement `EventProjection` directly when the
filter is fixed but the batch has additional rules. [MANA](../../services/catalyst/shop/src/market/mana_transfers.rs)
checks the transaction hash and emitter. The [registry](../../services/catalyst/shop/src/market/third_party_registry.rs)
orders changes before deriving provider state and repairs historical reviews
after publication. Both readers can bound their history by a published height.

**Stateful Shop writers.** Collections, NFTs, sales and rentals use the full
contract. A materialized table can change before the next publication, even
at the same height. Readers must check the corresponding version or
[`shop.projection_write` acknowledgements](../../DATABASE.md#fold-written-projections-and-their-publication)
in the same snapshot as the data. A projection that writes catalogue rows
or can veto publication needs the transactional hook. Cursor-only publication
is safe only when the guarded cursor update is sufficient.

**LAND.** A range without an authorization event can advance scan coverage
without changing rights. LAND verifies registry identity, history, branch,
coverage and freshness according to the consumer. The [reader contracts](../../services/catalyst/land-authz/src/lib.rs)
allow ten minutes for public queries, thirty minutes for deployment checks
and 330 seconds for scene rewards. Missing evidence must leave the
authorization decision unavailable.

## Migration and consequences

1. Preserve the lease key, chain binding, deployment, event identity,
   checkpoint semantics and reader API. A wider filter can require older
   events. Decide on backfill or rebuild before reusing the cursor.
2. Compare old and new writers on identical input in separate databases.
   Check empty and shortened ranges, reorgs, partial repairs, lease loss
   and published reader answers. Compare physical requests, database work,
   memory, throughput and tail latency under equivalent load.
3. Rehearse an old → new → old handoff against one durable history. Drain
   or fence the prior owner before the successor acquires the lease.
   Verify the cursor hash, outstanding work and reader decisions after
   each switch. Never run a second live writer as a comparison job.
4. If a gate fails, stop the replacement and reacquire with the previous
   binary only when its storage and history contracts remain compatible.
   Keep reads unavailable if identity or coverage is uncertain. A storage
   incompatibility requires its own migration and recovery decision.

This design retains two domain runners and requires domain-specific tests.
It keeps the shared runtime independent of Shop and LAND SQL. A common
publication schema would lose the distinction between a versioned event
history, a mutable catalogue and authorization evidence. Changing scan
widths, parallelizing dependent commits or replacing a source requires
separate evidence and is outside this decision.
