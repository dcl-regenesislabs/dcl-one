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

## From a block to a reader

Catalyst follows the chain by polling. Each projection declares which
logs it needs. A **network supervisor** is a background job inside
`catalyst index` that coordinates the projections registered for one
blockchain network. It wakes when a projection is due. The network's
driver decides which projections can share a read. A **chain walker**
fetches and verifies a range of blocks. Each projection processes its
matching logs. Readers query PostgreSQL and can run in other processes.

The supervisor loop, window reader and log router live in
`catalyst-chain-index`. Shop supplies a driver that connects those parts
to the projections, leases and PostgreSQL transactions it owns.

For example, suppose Polygon block 108 revokes a committee membership.
The Committee writer decodes the log and stores it with its position in
the block. If the published height is still 107, Builder cannot use the
revocation yet. Once the writer publishes through 108, the membership
query considers the latest event per wallet up to that height, ordered
by block and log index. If the publication expires, the answer becomes
unavailable. An empty member list would be a different answer.

```mermaid
flowchart LR
    S["Network supervisor picks due work"] --> W["Projections supply filters"]
    W --> Q["Read and verify a block range"]
    Q --> R["Route matching logs"]
    R --> A["Committee events"]
    R --> B["Other projection events"]
    A --> PA["Committee publication"]
    B --> PB["Independent publication"]
    PA --> U["Builder reads membership"]
```

A **pass** is one scheduled attempt. It can scan several **windows**, each
a bounded inclusive block range. A **checkpoint** identifies a block and
hash so the next pass can verify the branch. A **fold** processes captured
history into the form a reader uses. Committee can derive its answer at
query time, while Rentals maintains derived rows. **Publication** records
which result readers may use subject to their freshness and coverage checks.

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
    subgraph Shop["catalyst-shop"]
        Driver["ShopDriver"] --> Walker["Pass and projection adapters"]
    end
    subgraph Common["catalyst-chain-index"]
        Supervisor["Network supervisor"] --> Slots["Scheduling slots"]
        Policy["Scan ranges and budgets"]
        Reader["Window verification and log routing"] --> Source["LogSource"]
        Source --> RPC["RPC transport"]
    end
    Root["catalyst index"] --> Supervisor
    Root --> Land["LAND leased periodic job"]
    Supervisor --> Driver
    Walker --> Policy
    Land --> Policy
    Walker --> Reader
    Land --> RPC
    Walker --> ShopDB[("Shop events, cursors and projections")]
    Land --> LandDB[("LAND events, cursor and rights")]
    Readers["Shop and Builder readers"] --> ShopDB
    Authority["LAND authorization and public readers"] --> LandDB
```

- The [index process](../../services/catalyst/src/index.rs) assembles the
  services. [Fleet eligibility](2026-12-11-fleet-jobs-standby.md) determines
  which processes can run them. Reader processes can use a publication
  produced by another process.
- The [network supervisor](../../services/catalyst/chain-index/src/runtime/supervisor.rs)
  scans due slots, wakes on lease loss, collects completed tasks and drains
  outstanding work at shutdown. It calls the network's driver at each step.
- [`ShopDriver`](../../services/catalyst/shop/src/market/chain_jobs.rs)
  requests leases, chooses compatible projections, dispatches solo or
  grouped work and applies retry delays and endpoint cooldowns. Each lease
  acquisition gets a fresh projection instance. Grouping grants no authority
  over a peer's cursor.
- The [shared window reader](../../services/catalyst/chain-index/src/runtime/walker.rs)
  checks the requested range, timestamps and branch evidence. The
  [router](../../services/catalyst/chain-index/src/runtime/routing.rs)
  combines compatible filters and returns an ordered log batch per member.
  Neither component writes a cursor.
- The [solo](../../services/catalyst/shop/src/market/chain_walk.rs) and
  [grouped](../../services/catalyst/shop/src/market/chain_group.rs) Shop
  passes choose the target, verify chain identity, recover from branch
  changes and commit each projection's rows under its ownership fence.
- [LAND](../../services/catalyst/land-authz/src/indexer.rs) uses its own
  leased job, registry identities, checkpoint recovery, timestamp repair and
  rights fold. It consumes the same range and budget primitives as Shop.
  Its scheduler and authorization SQL stay in LAND.
- [Shared RPC](2026-11-13-shared-chain-rpc.md) handles provider calls.
  Shop can also use its configured Portal admission or shadow path. A shadow
  comparison cannot advance the writer. Mirrors, derived jobs and financial
  settlement retain separate schedules and replay rules.

## Polling, leases and replicas

At startup, [`spawn_jobs`](../../services/catalyst/shop/src/market/chain_jobs.rs)
starts one network supervisor for each network with runnable projections.
A process serving Ethereum and Polygon can therefore run two jobs,
`chain-walk-ethereum` and `chain-walk-matic`. For each job, Shop builds its
`Supervisor` configuration and passes a `ShopDriver` to the shared loop.
Networks without runnable projections skip this step.

The supervisor keeps one scheduling slot per projection. In a fleet, a
**lease** gives one process the turn to run one projection. For example,
`nft-index-matic` covers Polygon NFT indexing. Sales has its own lease.
`ShopDriver` requests leases independently. The supervisor wakes when a projection
is due, a task finishes or a lease is lost. With leases disabled, the
process runs all its configured projections and still checks cursor ownership.

- A projection has at most one attempt in flight. Different projections
  can run concurrently. By default the next regular attempt starts five
  seconds after completion. A failed attempt increases that projection's
  retry delay. An endpoint cooldown can defer several users of that endpoint.
- Even at the tip, a pass can check freshness or perform time-dependent
  work. Only independent Committee passes can slow their polling when
  idle backoff is enabled. See the [cadence and reset rules](2026-12-12-catalyst-chain-indexers.md#scheduling-and-publication).
- A lagging projection resumes from its own durable progress. A pass can
  exhaust its budget before catching up. A later pass continues the scan.

Suppose replica A holds the Polygon NFT and Sales leases and replica B
holds Collections. A can group NFT and Sales locally. B can query some
of the same blocks independently. No process distributes a global stream
of logs to the other replicas. If A stops, an eligible successor can
acquire either lease, load that writer's cursor and verify its hash.
The new lease clears local scheduling state and preserves committed history.

The arrows show two replicas polling the same provider and committing
to the same database. The writer names show the leases held in this
example. Another allocation is possible after a restart.

```mermaid
flowchart TB
    subgraph A["Replica A"]
        NFT["NFT"] --> Group["Local group walker"]
        Sales["Sales"] --> Group
    end
    subgraph B["Replica B"]
        Collections["Collections"] --> Solo["Solo walker"]
    end
    Group --> RPC["Polygon RPC"]
    Solo --> RPC
    Group --> DB[("PostgreSQL")]
    Solo --> DB
```

### How one read serves two processors

Suppose NFT and Sales are idle at the same checkpoint on A and use the
same endpoint. When one is due, the other can join if it is due or eligible
for an early invitation. The [group walker](../../services/catalyst/shop/src/market/chain_group.rs)
checks whether the projections can share this window.

1. Each projection supplies its filters. Shop calls `routing::filter_of`
   for each member and `routing::union` for the group. The router combines
   allowed first topics per contract and groups addresses by the resulting
   topic set. One window can still require several `eth_getLogs` calls.
2. Shop passes the combined filters and common checkpoint to
   `walker::read_window`. The reader checks the returned prefix and the
   headers around the read. If the checkpoint hash has changed, Shop
   withdraws each affected publication and schedules independent recovery.
3. On a matching branch, `routing::route` tests each log against the
   original filters in the same member order. A transfer matching both
   reaches both. A sale matching only Sales reaches Sales.
4. Shop commits NFT before Sales because Sales can use NFT history to
   determine the seller. Each member commits its own coverage, even for
   an empty batch. They can finish folding and publishing at different times.

A filter that constrains later topic positions needs a solo walk. A writer
can also request one for backfill. After a shared read fails, a fallback
uses the remaining budget and the next full attempt runs alone. This gives
the projection a chance to progress even when a combined query keeps failing.

## Interfaces in the implementation

| Boundary | Contract | Invariant |
| --- | --- | --- |
| Registration | [`Registration::expected` and `bind`](../../services/catalyst/shop/src/market/chain_jobs/registration.rs) | Monitoring can retain a missing source. Execution needs a bound source, lease name and factory. |
| Network driver | [`NetworkDriver`](../../services/catalyst/chain-index/src/runtime/supervisor.rs) | Keep slot identities stable, mark all participants busy at dispatch and handle a failed task by its ID. Drain completions before releasing leases. |
| Scheduling | [`Slot` and `IdleCadence`](../../services/catalyst/chain-index/src/runtime/schedule.rs) | A fallback spends its remaining budget. A new lease clears the in-memory checkpoint and fallback state. |
| Read admission | [`Budget` and `ScanRange`](../../services/catalyst/chain-index/src/runtime/scan.rs) | Shop allows a first paid read for progress. LAND applies a strict remaining allowance. A returned prefix must end inside the requested inclusive range. |
| Source | [`LogSource`](../../services/catalyst/chain-index/src/logs.rs) | The chain walker validates headers, timestamps and coverage before offering a window to a writer. A network label such as `matic` alone cannot distinguish Polygon from Amoy. |
| Projection | [`ChainIndex`](../../services/catalyst/shop/src/market/chain_walk.rs) | The writer defines filters, capture, extra coverage, rewind, fold, publication and repair. `walks_alone` controls sharing. `holds_fold` can defer folding while an existing publication is within `READY_WINDOW`. |
| Commit | [`commit_window` and `CommitReceipt`](../../services/catalyst/shop/src/market/chain_walk.rs) | A receipt reports committed height, input logs and written rows only after commit. The durable cursor and hash remain the source of truth after restart. |

Logical budget charges and physical HTTP attempts answer different
questions. A grouped read can debit several logical budgets while sending
one request. The [metrics guide](../../METRICS.md) describes sender attribution.
Provider prices and billable units require separate evidence.

## A Shop pass

The diagram follows one solo pass. A grouped pass uses the same shared
reader and adds the routing step above. The commit step
includes the [ownership fence and lock order](2026-11-20-chain-index-cursor-ownership.md)
required by that projection. Fold work can span multiple transactions.

```mermaid
sequenceDiagram
    participant S as Network supervisor
    participant A as ShopDriver
    participant W as Shop pass
    participant V as Shared window reader
    participant R as LogSource
    participant P as Projection
    participant D as PostgreSQL
    S->>A: Dispatch a due slot
    A->>W: Start task under the current lease
    W->>D: Load bound cursor and ownership
    W->>R: Check chain, stored hash and safe target
    loop While work is admitted
        W->>P: Plan filters from committed progress
        W->>V: Supply range, filters and checkpoint
        V->>R: Read headers, logs and missing timestamps
        R-->>V: Return evidence for a prefix
        V-->>W: Return checked prefix and branch status
        W->>W: Continue only on matching branch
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
    W-->>S: Task completes
    S->>A: Settle result for the slot
    A-->>S: Updated checkpoint and next due time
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
    participant B as Original owner of B
    participant N as Successor for B
    participant D as PostgreSQL
    G->>R: Request blocks 101 through 120
    R-->>G: Return prefix through 108
    G->>G: Verify prefix through 108
    G->>A: Deliver matching events
    A->>D: Commit events and cursor at 108
    D-->>A: Success
    G->>B: Deliver empty event set
    Note over B,D: B loses its lease and the successor advances owner_generation
    B->>D: Attempt cursor advance to 108
    D-->>B: Ownership fence fails
    Note over A,B: A retains 108 and B must reload durable state
    N->>D: Read cursor and hash
    D-->>N: Still at 100 in this example
    N->>R: Revalidate the branch before resuming at 101
```

Lease loss cancels participating work. A completed transaction survives
cancellation. If acknowledgement is lost, reload durable state before
choosing the next range. On a branch mismatch, reconcile the checkpoint
and undo dependent state before extending the history. Follow the domain's
rebuild or quarantine policy if no trusted prefix remains.

The [post-fold coordinator](../../services/catalyst/shop/src/market/chain_walk/post_fold.rs)
shares a head observation only for an idle group. Each participating
writer must finish recording its fold before dispatch. A late
fold needs a fresh read. Each projection applies its own lag and publication
checks. Sharing a response therefore creates neither a group transaction
nor a simultaneous publication guarantee.

## Choosing the domain boundary

Start with the reader. If an existing publication covers the question,
query it directly. Otherwise choose the smallest interface that can express
the history, recovery and publication rules. The arrows below describe
Rust implementations and type relationships.

```mermaid
flowchart BT
    MemberSet -->|implements| StoredEvent
    StoredEvent -->|payload bound for| Adapter["EventIndex&lt;E&gt;"]
    Adapter -->|implements| EventProjection
    Custom["MANA and registry"] -->|implement| EventProjection
    EventProjection -->|blanket implementation| ChainIndex
    Full["Stateful and custom writers"] -->|implement directly| ChainIndex
```

| Writer | Entry point | Reason |
| --- | --- | --- |
| Committee | `StoredEvent` | One event signature and fixed contracts |
| MANA transfers and third-party registry | `EventProjection` | Custom batch checks or repair |
| Collections and NFT | `ChainIndex` | Discovery and coverage can depend on earlier work |
| Sales, including Ethereum sales | `ChainIndex` | Venue-specific processing and derived sales |
| Rentals | `ChainIndex` | Time can change the result between events |
| [Trade events](../../services/catalyst/shop/src/market/trade_events.rs) | `ChainIndex` | Captures trade logs and folds derived state |
| LAND authorization | Independent runner with shared scan policies | Registry and rights evidence have their own lifecycle |

Follow the [implementation checklist](2026-12-12-catalyst-chain-indexers.md#adding-a-projection)
to register and test a writer.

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
orders changes before deriving provider state and can repair historical reviews
after publication when budget remains. Both readers can bound their history by a published height.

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

## Performance and alternatives

Grouping saves repeated header reads and overlapping log queries when
writers align. Independent polling preserves progress when they diverge.
A single shared cursor would make a slow writer delay its peers or lose
its place. Per-writer cursors cost additional database updates. Skipping
unchanged fold writes and using a single guarded update for cursor-only
publication limit that cost without relaxing the ownership check.

A central reader with a durable event stream could share work across
replicas. It would need to prove coverage even for empty ranges, handle
newly discovered contracts, invalidate orphaned history and retain enough
data for delayed readers. Eager reads could increase traffic for a writer
that currently batches several blocks. Revisit this option if measured
cross-replica duplication justifies storage, delivery and replay costs.
Request counts alone cannot establish which reads were interchangeable.

### Reusing the runtime in another domain

For a new Shop projection, implement the matching adapter and add it to
the existing registration list. The driver dispatches the existing Shop passes,
which fence writes, group filters, budget retries and publish results.

A domain with a different cursor schema can implement `NetworkDriver`
directly. Bind each slot to a stable registration, expose the lease loss
token and start each task with the supervisor's shutdown token. On
completion, advance from durable history and choose the next due time.
During shutdown, collect any late acquisition and release it without
starting another pass. Test lease loss during a write and a restart after
a committed prefix before handing over a live writer.

A domain can also use just the window reader or scan policies. LAND keeps
its periodic job and authorization evidence. It uses `Budget` and
`ScanRange` independently of the network supervisor.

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
