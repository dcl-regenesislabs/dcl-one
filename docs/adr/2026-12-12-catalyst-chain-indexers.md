# ADR: Building and maintaining Catalyst chain indexers

- Status: Accepted
- Date: 2026-12-12

For the component diagram and pass sequence, see the proposed ADR
[Shared runtime for Catalyst chain indexers](2026-12-13-catalyst-index-runtime.md).
Use this handbook to implement, test and operate a projection.

## Context

Several consumers need answers from the same Ethereum or Polygon history.
For example, Builder must distinguish an empty committee from an index that
cannot yet tell who serves on it. A successful log request alone cannot
answer that question. The worker can stop after writing events, a chain can
reorganize, or a reader can see rows from a fold awaiting publication.

## Decision

Share chain reads and scheduling. Give each Shop projection its own durable
progress, recovery and publication. The domain owns the interpretation of
events and the evidence a reader needs before it can serve an answer.

| Component | Responsibility |
| --- | --- |
| [`catalyst index`](../../services/catalyst/src/index.rs) | Starts the market and LAND jobs, connects to PostgreSQL, checks configuration and exposes private metrics. |
| [`catalyst-chain-index`](../../services/catalyst/chain-index/src/logs.rs) | Provides `LogSource`, log groups and request accounting. [RPC transport](../../services/catalyst/chain-index/src/rpc.rs) handles headers, log ranges and provider errors. |
| [Shared runtime](../../services/catalyst/chain-index/src/runtime/mod.rs) | Provides inclusive range validation and request budgets to both domains. Shop also uses its scheduler, window reader and log router. LAND retains its leased periodic job and strict request limit. |
| [Network supervisor](../../services/catalyst/chain-index/src/runtime/supervisor.rs) | The loop schedules work and drains tasks on shutdown. [ShopDriver](../../services/catalyst/shop/src/market/chain_jobs.rs) handles lease requests, grouping and retries. Each projection has its own lease and budget. [Grouped walks](../../services/catalyst/shop/src/market/chain_group.rs) let compatible projections share reads while committing independently. |
| [Chain walker and `ChainIndex`](../../services/catalyst/shop/src/market/chain_walk.rs) | Shop verifies chain identity and durable progress. Solo and grouped passes use the [shared window reader](../../services/catalyst/chain-index/src/runtime/walker.rs) to verify each range. The implementation selects logs, writes events, folds domain state and undoes orphaned work. |
| [LAND authorization](../../services/catalyst/land-authz/src/indexer.rs) | Shares RPC transport and owns its registry filters, cursor, timestamp repair, rights fold and readiness rule. |

Before adding a job, check whether a reader can answer from a published
index. If the necessary events already exist, derive the answer at that
publication. Add a separate Shop projection when the history needs its own
coverage, progress or recovery. Keep subgraph mirrors on their own completion
rules. The [shared RPC decision](2026-11-13-shared-chain-rpc.md) describes
where transport ends and domain policy begins.

## How a Shop projection advances

Shop chooses a target using Ethereum confirmation depth or Polygon
finality. The shared reader checks each window against the stored block
hash. Shop handles a mismatch before committing any events.
A projection is one index on one network. Its `shop.chain_cursor` row binds
that history to a specific `chain_id`. For example, `matic` can mean Polygon
or Amoy. The [cursor ownership decision](2026-11-20-chain-index-cursor-ownership.md)
defines lease acquisition, lock order, chain proofs and recovery.

| Stage | Durable evidence | What a reader can conclude |
| --- | --- | --- |
| Walk | The event writes and cursor advance commit together through the verified end of the window, recorded in `last_block` and `last_block_hash`. | The worker has covered the range, including blocks without matching events. |
| Fold | The projection processes events through a target. Shop records progress in `fold_through`. | Derived rows may already have changed. A fold can still owe repairs or a publication check. |
| Publish | After checking the head and eligibility, the worker commits `folded_block`, `folded_at` and any state written by the publication hook together. | A reader can serve that version if its chain, history, freshness and projection checks pass in the same snapshot. |

Suppose the index publishes block 100 and walks to 110. An event reader
whose contract permits it can still answer at 100 by bounding **every**
event query at 100. A reader that requires the latest walk waits until
`folded_block = last_block`. A table overwritten by a fold through 110
cannot answer at 100 merely by filtering its rows. Check the marker written
with those rows or the publication acknowledgements in
[`shop.projection_write`](../../DATABASE.md#fold-written-projections-and-their-publication),
as appropriate. This also matters when a repair
changes rows at the same height.

## Adding a projection

Use the [committee writer](../../services/catalyst/shop/src/market/committee_index.rs)
and [committee reader](../../services/catalyst/chain-index/src/committee_index.rs)
as a small example. The writer keeps `MemberSet` events from the contracts
on the selected chain. The reader takes each wallet's last event in block
and log order through the published height. It returns `None` when the
publication is unavailable and an empty list when the committee is empty.
[Builder](2026-12-04-builder-committee-from-the-committee-index.md) refuses
a decision when the publication is unavailable.

1. **Define the history.** Pick a stable index name, network, supported chain
   IDs, deployment block and contracts. Specify the event order, identities,
   consumers and freshness requirement. Plan a backfill or rebuild if a
   changed filter would have selected older events.
2. **Store the evidence.** Add event keys that separate chains and make
   duplicate delivery harmless. Index the queries used by the fold and
   rewind. Update the [fresh schema](../../schemas/30_shop.sql) and add a
   [migration](../../schemas/migrations) for existing databases. Record
   cross-area reads in [table edges](../table-edges.toml) and document
   ownership and workload in [DATABASE.md](../../DATABASE.md#market-chain-index-cursors).
3. **Select the writer.** Use the event adapter below for simple event histories.
   For a custom `ChainIndex`, return the filters for the requested range
   from `groups`. Validate emitters and payloads in the decoder. Use the
   connection passed to `write` for all window writes and report rows
   actually written. Use `record_coverage` for additional filter evidence.
   Let the walker advance to the end the source proved, which can be
   earlier than the requested end.
4. **Make changes reversible.** Implement `rewind` to remove events above
   the retained height and invalidate or recompute dependent state. Review
   notification cursors and other projections that used those events.
   Override `clear` if rebuilding must also remove state a rewind retains.
5. **Define publication.** Handle incremental `fold` calls and a rebuild
   with `since = None`. Fence each writing transaction with `owner.check`.
   If a fold commits rows that cannot be served, clear the publication
   marker in that transaction. A later head read can fail. For state that
   must change atomically with publication, use `publish`. Returning
   `Some(reason)` there rolls back the publication attempt and preserves
   the previous publication.
6. **Wire the worker and reader.** Follow the [configuration](../../services/catalyst/config/src/shop.rs)
   through [settings](../../services/catalyst/src/settings.rs) to
   `chain_jobs::visit_projections`. This registration feeds both
   `projections` for scheduling and `expected_cursors` for monitoring.
   Check the lease name, enabled networks and endpoint selection. Reuse the
   appropriate readiness helper in the reader, such as `is_ready_on`
   when the fold must match the latest walk. Read readiness and data
   in one statement or a consistent snapshot. Exercise the consumer's
   unavailable response as well as its successful empty response.

### Choosing the implementation

| History and reader contract | Implementation | Reference |
| --- | --- | --- |
| One signature, static contracts, answers derived from published events | Implement `StoredEvent` and use `EventIndex<E>` | Committee membership |
| Fixed filter with a custom batch decoder or post-publication repair | Implement `EventProjection` | MANA transfers and the third-party registry |
| Derived rows, queues, time-based work or custom publication | Implement `ChainIndex` and share fold preparation where appropriate | Rentals and sales |
| Dynamic filters or incomplete older ranges | Use `ChainIndex` with pass initialization and the required coverage and backfill hooks | Collections and NFTs |

### Scheduling and publication

If a Shop projection needs a gate, keep the check asynchronous and safe
to cancel. The same member deadline applies on a solo attempt, a shared
walk and a solo retry after a shared read fails. The gate can perform its
own work, such as saving collection hints. Preserve any committed progress
and make a fresh invocation safe after cancellation. A timed-out gate
cannot start the walk. A solo walk that already passed its gate has no
additional time limit from this check. Revalidate mutable prerequisites
at the write boundary when correctness depends on them.

A Shop pass may start one paid window before enforcing its remaining budget.
A fallback carries that budget with it. LAND includes earlier work in its
strict cap. Neither policy changes the configured scan width. Shared Shop
walks commit in order. Only idle groups share a post-fold head observation.
Participants must finish recording their folds before the request starts.
They wait for peers on one shared one-millisecond timer. All ready peers can
proceed sooner. Late arrivals issue a fresh read.
A failed observation fails the participating closes without a second wave
of requests. Each projection still validates its own lag and ownership.

Keep the transactional publication default when a projection writes derived
state or can veto publication. Only select `cursor_only_publication` when
the fenced cursor update is sufficient. This bypasses `publish` but still
runs post-commit hooks. The event adapter does this for the whole family.
MANA validates the transaction hash, emitter and block time. The registry
orders events before applying provider changes and repairs reviews after
publication. Neither slows its polling.

Idle scheduling is disabled by default. With `MARKETPLACE_INDEX_IDLE_BACKOFF=true`,
Committee can slow its polling after independent passes. A shared close
keeps the base interval. On a moving Polygon chain the head usually changes
between polls, so expect savings mainly during chain or provider stalls.
With the default five-second interval this can add ten seconds to detection
of a membership change after a stall.
After three consecutive published passes without cursor progress at the
same head, both opening and closing heads must still match and the cursor must
be at the safe tip. When these conditions hold, the interval
doubles. After four it quadruples, capped at 15 seconds without shortening
a longer configured interval. A changed head, progress, failed attempt,
lease loss or missing publication resets the delay. A compatible group
can still invite it early. Leave the cap unset for projections with a
deadline or independent work on idle passes.

### A complete event example

Start from `MemberSet` in the [committee writer](../../services/catalyst/shop/src/market/committee_index.rs).
The event tells whether a wallet belongs to the committee. One wallet can
appear several times in a block, so a key of just wallet and height would
lose the event that decides membership.

1. The adapter is internal to Shop's `market` module. Read the contract
   for `StoredEvent` in `market/event_index.rs`. Define
   a payload and set its `INDEXER`, `NETWORK` and `TOPIC`. Use a separate
   `EventIndex::new(chain_id, contracts, start_block)` for each deployment.
   Supply lowercase addresses. Select by chain ID because Polygon and Amoy
   share the database label `matic`.
2. Implement `decode` for the indexed arguments after the signature and the
   data bytes. For `MemberSet`, require one indexed address and a single
   ABI boolean word. The adapter checks the emitter, signature, block,
   log index and timestamp. A decoding error fails the entire batch.
3. In `insert`, bind the `EventRow` columns on the supplied connection.
   Preserve log order and report affected rows. An empty window skips
   this call but still proves progress. In `rewind`, delete only the
   network's suffix strictly above the retained block.
4. Register the deployment and bind the reader as in step 6 above.
   The adapter needs no separate materialized fold. The committee reader
   checks readiness and returns the latest value in block and log order
   across the configured contracts. A later unpublished removal must leave
   the previous published grant visible.
5. Use `market/index_tests/replay.rs` to compare isolated databases with
   identical canonical histories. Check both stored rows and published
   answers after a restart and after replacing a fork. Change the selected
   deployment and confirm the old database cannot answer for the new chain.

### Materialized and backfilled projections

Keep the projection's existing transaction, statement settings and lock
order. Rental, sales and NFT event logs share fold preparation.
Call `EventLog::prepare` on that transaction with the previous fold boundary.
Use `None` for a rebuild.
The returned range supplies the lower bound used by SQL. When independent
repairs require a query on every pass, run it even on an empty range.
For event-driven output, `range.plan` runs the supplied probe only during
incremental work. Propagate its error. Keep the owner fence and publication
checks outside the idle shortcut.

The [rental fold](../../services/catalyst/shop/src/rentals/index.rs) rebuilds
on the first fold of a new cursor owner generation on Sepolia.
Expiry is a separate status job.
The [bid fold](../../services/catalyst/shop/src/market/sales_index.rs) processes
its network's late seller and acceptance repairs. NFT order and LAND
events can require work even if no ownership keys changed.

Check where the target version calls `begin_pass`. When both shared and
solo walks call it, reset pass-local filters there. Versions that call it
only for shared walks also need a reset in the solo walk's `lanes` hook.

For older ranges, use `Backfill::read` when the `lanes` hook receives a
`Backfill` reader. It counts requests and checks the branch against the
cursor when one is present.
Resume after the returned `window.reached`, even if the request asked for a
later end. Commit rows and progress in the same fenced transaction. A stop
between windows leaves work for the next pass. A collection waiting for a
seed can retain its prior published catalogue. An NFT fold that committed
partial results must withdraw its publication in that transaction.

## Maintaining an index

An empty log window can still require a repair, expiry, backfill, ownership
check or freshness update. Before skipping work, prove that none is due.
Keep request limits and closing chain checks when sharing reads. Compare
actual HTTP sends, database rows changed, WAL volume, memory and time to
publication under the same input and concurrency. Separate idle cost per
hour from catch-up cost per committed block. A walk budget and a provider
invoice count different things.

| Change or failure | Check |
| --- | --- |
| Decoder, filters or schema change | Compare a fresh replay with an upgrade and incremental replay. Include duplicate logs and two events for one key in the same block. Compare derived rows, cursor hash, publication and consumer results. |
| Partial range, stalled RPC or shared read failure | Advance only through proven blocks. Check the solo and grouped results agree. An unavailable header cannot establish a fork. |
| Restart or lease loss | Stop after the walk and between fold and publication. Resume from durable state. Show the old generation cannot commit, rewind or publish after takeover. |
| Reorganization | Replace a branch, including a fork older than retained checkpoints. Compare the recovered result with a clean replay of the replacement chain and check dependent readers during recovery. |
| Idle optimization | Exercise no new blocks with repairs pending, then with nothing pending. Check both output stability and publication freshness. |

For a local starting point, set `CATALYST_TEST_DATABASE_URL` to a disposable
PostgreSQL cluster where the test user can create databases. Database tests
can return early when it is unset. Run from `services/catalyst` and confirm
the expected tests ran and created scratch databases.

```sh
cargo test --locked -p catalyst-shop --features test-support --lib -- committee_index --nocapture
cargo test --locked -p catalyst-shop --features test-support --lib -- chain_walk chain_jobs index_tests --nocapture
cargo test --locked -p catalyst-chain-index --lib
```

Run the replay commands below in a shell script. Cargo can report success
with zero matching tests, so check for both chains and the benchmark
before running them. Use a quiet, disposable cluster with
`pg_stat_statements` preloaded and a scratch superuser to install the
extension.

```sh
set -eu
: "${CATALYST_TEST_DATABASE_URL:?Set a disposable PostgreSQL URL}"
tests=$(cargo test --locked -p catalyst-shop --features test-support --lib -- --list)
for name in polygon_committee_replay_matches_a_single_window \
            amoy_committee_replay_matches_a_single_window \
            benchmark_committee_replay; do
  printf '%s\n' "$tests" | grep -F "::$name: test" >/dev/null || {
    echo "Missing $name. Check that the replay fixture is present." >&2
    exit 1
  }
done
cargo test --locked -p catalyst-shop --features test-support --lib committee_replay_matches
cargo test --locked -p catalyst-shop --features test-support --lib benchmark_committee_replay -- --ignored --nocapture
```

Compare cold and warm samples separately. For source investigations use
`catalyst shop compare-sources` on the same network, range, index and filter
fingerprints. The committee comparison selects Polygon mainnet. Use
the replay tests for Amoy. Inspect coverage and equality first.
Compare `sends` for HTTP requests. When the report includes
`totals.rpc_reads` and `totals.portal_reads`, compare the elapsed time
and call count for each source. Short pages can trigger alignment retries.
See the [measurement guide](../../METRICS.md) for loopback measurements.
Neither source timings nor HTTP counts establish a provider's bill.

Use the [indexer release checks](../../services/catalyst/docs/indexer-release-checks.md)
to test recovery and rehearse a version change on disposable data.

For rollout, apply the schema upgrade before enabling a writer that depends
on it. Compare the new reader with the existing answer at the same block
before switching consumers. Verify the old binary understands the new
leases, fences and recovery points before rolling back. Follow the
[cursor deployment rules](2026-11-20-chain-index-cursor-ownership.md#decision)
when versions differ.

## Diagnosing a stalled publication

Start with the [index metrics](../../services/catalyst/src/index/metrics.rs)
for the affected source and network. Check sample time, source observation,
whether publication is expected and whether the cursor is held at its configured stop.
A partial history started for measurement cannot serve a full-history
reader. Inspect the durable state with this read-only query.

```sql
SELECT indexer, network, chain_id, full_history, owner_generation,
       last_block, fold_through, folded_block, folded_at,
       diverged_at, quarantined_at, quarantine_reason, rebuild_requested_at
FROM shop.chain_cursor
ORDER BY indexer, network;
```

- **Walk behind the head.** Check the endpoint's chain ID, lease holder,
  provider errors, request budget and last committed checkpoint.
- **Walk advancing, publication behind.** Compare `last_block`,
  `fold_through`, `folded_block` and fold age. Inspect pending work,
  transaction waits and the closing head check before increasing RPC capacity.
- **Diverged or quarantined.** Divergence withdraws publication while the
  worker looks for a common checkpoint. Quarantine blocks progress until
  the history can be trusted. Follow the [operator procedures](../../DATABASE.md#market-chain-index-cursors)
  for revalidation or a fenced rebuild. Never advance a cursor by hand to
  make a reader ready.

## Consequences

Independent commits let one projection recover while its peers continue.
They also allow projections to publish at different heights. A consumer
combining them must define a compatible snapshot and check each input.
A shared walk gives no guarantee of simultaneous publication.
