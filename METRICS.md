# Measured query workloads

## Explore mirror starts and derived-row reads (2026-12-08)

A start no longer repeats a catalogue mirror's pass that completed within its interval, and the reads of the rows derived from this node's scenes have indexes (DATABASE.md, "Place catalogue mirror starts and derived-row reads").

**Before,** on the development deployment, 2026-12-08:

- Every deploy ran a full places, worlds and events pass. The places mirror's upsert gained about 263 calls at each deploy, at about 44 ms and 6,655 buffers a call. Deploys landed 23 to 41 minutes apart, so the deploy passes also stood in for the hourly one.
- `explore.place` had 26,244 rows in 16,732 pages, after 34.9M updates of which 1 was HOT.
- The derive's `PRUNE` (about 12 calls an hour) and the mirrors' `RECLAIM_LOCAL` (at every places and worlds pass) read 16,732 buffers a call by sequential scan. So did `PRUNE_RETURNING` and `RETIRE_DERIVED`, in 24 to 29 ms each; the POI sync's `REMOVE` read 15,242 (plans of their read-only forms, 14:53Z).

**After,** in tests:

- `a_start_within_the_interval_of_a_complete_pass_reads_and_writes_nothing`: the job's first run after a complete pass reads no upstream page, leaves every row version and the pass marker as they were, and announces the rest of the hour.
- `a_deferred_mirror_passes_once_the_rest_of_its_interval_ran_out`: with 3 s of a 60 s interval left, the next pass runs 3 s later, not 60.
- The local plans are in DATABASE.md: 1 to 6 buffers where the development deployment's shape read 5,249.

**Series.** A deferred run counts as a successful pass. `dcl_job_runs_total{worker, outcome="success"}` gains one for it, and `dcl_job_duration_seconds{worker}` gets a near-zero sample (one statement). The mirrors' duration histogram therefore mixes passes with deferred runs: read pass durations from the `place catalogue mirrored from upstream` line (and its worlds and events counterparts), and count deferrals from the `mirror pass deferred` info line, which carries `mirror` and `wait_s`. A deferred run also sets `dcl_job_last_success_timestamp_seconds{worker}` to its time: for a mirror that gauge says the job ran, not that the copy is fresh. The copy's freshness is `/api/status`'s `mirrors[].lag`, from `last_complete_pass_at`.

**To measure after the deploy:**

- the places mirror's upsert in `pg_stat_statements`: about 263 calls per hour of wall time, from the hourly pass alone, with no step at a deploy. Read it per hour, not per deploy, or the hourly pass looks like a regression;
- `PRUNE` and `RECLAIM_LOCAL`: under 50 buffers a call;
- one `mirror pass deferred` line per mirror after each deploy that lands within the interval.

## Shared failures of cached reads (2026-12-07)

The market read routes memoize some reads (`cache::TtlMap`): one request runs the read and the requests that arrive meanwhile wait for it. When that read failed, each waiter used to run it again, one after another, so under a stalled table request k answered at about k × the 10 s statement bound. Now the waiters of a failed read take its failure (DATABASE.md, "Read request statement bound").

**Before,** in a local census with every table held under `ACCESS EXCLUSIVE` and every read route called at once: the catalogue routes that wait on the MANA/USD rate read answered one after another.

| Route | Answered at |
| --- | ---: |
| `/v3/catalog/unified` | 10.0 s |
| `/v3/catalog/items` | 20.0 s |
| `/v3/catalog/related` | 30.0 s |
| `/v3/catalog/trending` | 40.0 s |
| `/v3/catalog/suggested` | 50.0 s |
| `/v3/catalog/suggest` | over 60 s (the census's limit) |

**After,** in the test `a_stalled_shared_read_answers_every_waiter_within_one_bound` (`economy.price_snapshots` held, two requests to each of those six routes at once): all twelve answer the bound's 503 within the bound plus 3 s, about 11 s for the whole test. The cut counter has 1 `statement_bound` (the request that ran the read) and 11 `shared`.

**To measure after the deploy:** `sum by (route, reason) (rate(dcl_read_statements_cancelled_total[1h]))`. Each `shared` warn line names the request that led the read (`shared_from`), and that request has a line of its own in the same 5 minutes: under the same `statement` when the read's cut was the request's first, else under the request's earlier cut, which is the only one it is counted for. Look for leaders whose own line shows `bound_ms` near the 100 ms floor: that is the trade-off DATABASE.md describes.

## Read route statement bound (2026-12-07)

Every statement a market read route runs is bounded at min(10 s, the time the request has left), on every connection the route takes (DATABASE.md, "Read request statement bound").

**Series.**

- `dcl_read_statements_cancelled_total{route, statement, reason}` counts **read requests with at least one cancelled statement** (SQLSTATE 57014), **or answered with another request's cut read**.
  - A request cut twice counts once, under its first cut, whichever kind. That keeps it comparable with the requests counted below.
  - `route` is the matched template, as in `dcl_http_requests_total`.
  - `statement` is a fixed name, or `unnamed`. The names: `profiles.tokens_v2`, `profiles.tokens_v1`, `names.owned`, `names.owned_many`, `names.owned_for_profiles`, `names.holders`, `nfts.total`, `nfts.page`, `catalogue.gate`, `item_offer.gate` (the grouped reads' and the items grid's gate), `items.stored_winners` (the items grid's winners from the stored item offers), `publications.current`, `indexes.status` (the reads of `/v1/indexes`), `economy.mana_usd` (the MANA/USD rate the catalogue routes price with), `owned.copies` (the wearable and emote copies a wallet holds, which the owned-items routes read), `trades.pass` (the trades mirror's last complete pass, checked before a route reads `shop.trades`).
  - `reason` is `statement_bound` when the request's own statement was cancelled. It is `shared` when the request waited on a cached read another request led and that read met a cut before it failed; `statement` is then that cut's, not a cut the leading request met before or beside the read.
- `dcl_read_requests_total{route}` counts the requests served inside a read scope: the denominator of the cut ratio. It holds the same population as the counter above. `dcl_http_requests_total` also counts write POSTs on templates a GET shares.
- One warn line per counted request: `read statement cancelled`, with `route`, `statement`, `reason`, `elapsed_ms` (since the request started), `bound_ms` (the session bound the request's last acquire set) and `request_id`. A `shared` line has `shared_from`, the leading request's id, in place of `bound_ms`. No SQL and no parameters.
- Read responses echo `x-request-id`: the client's when it is 1 to 64 letters, digits and dashes, else `cf-ray`, else a generated id.

**Before,** on the dev deployment's `pg_stat_statements` (reset 2026-10-19, read 2026-12-07 14:27Z, role `catalyst`). These are the statements read routes ran past about 5 s:

| Statement | Read routes | Calls | Mean | Max (since) | Bound before |
| --- | --- | ---: | ---: | ---: | --- |
| Profile ownership, v2 items | profiles, outfits, explorer and owner wearables and emotes | 26,008 | 235 ms | 45.8 s (11-24) | 60 s (pool) |
| Profile ownership, v1 items | same | 18,860 | 109 ms | 24.5 s (11-24) | 60 s (pool) |
| Owned NAMEs | the NAME routes, the profiles' names | 26,079 | 42 ms | 8.8 s (11-24) | 60 s (pool) |
| Weighted neighbours | `/v3/catalog/suggested` | 298 | 180 ms | 8.9 s (12-03) | 10 s (transaction) |
| Unified trades listings | `/v3/catalog/{shop,legacy,unified}`, items by keys | 322–8,794 | 184–508 ms | 5.2–7.1 s | 10 s (transaction) |

- **The three 11-24 maxima belong to SQL shapes since replaced.** The profile ownership reads now start from an owner-first index (#3628, 12-06), and owners' NAMEs come through the owner items index (#3663, 12-07). On 12-07 the replacements read:
  - v2 ownership: 148 calls, mean 19 ms, max 511 ms;
  - owned NAMEs: 1,300 calls, mean 19 ms, max 856 ms.

  The v1 replacement had no calls yet. The old shapes had none all day.
- **pgss gives no distribution,** so how many calls passed 10 s before is unknown.
- **One unified items page completed in 23.2 s** although both of its route callers bound it at 10 s. The only caller with a longer bound is the 5-minute fixture measurement tool. `application_name` tells them apart from now on.

**To measure after the deploy:**
- `sum by (route) (rate(dcl_read_statements_cancelled_total[1h])) / sum by (route) (rate(dcl_read_requests_total[1h]))`, per route;
- the warn lines' `statement` and `elapsed_ms`;
- the calls of the hook's two utility statements in `pg_stat_statements`, one per acquire.

## Community ranking event reads (2026-12-06)

The `community-ranking-events` job, every minute.

**Before**, the dev deployment's `pg_stat_statements` since 2026-10-19, read 2026-12-06. The scan walked every `explore.event` id in pages of 100. The catalogue had 9,460 events; 726 of them were local events of local communities, the only ones that can contribute.

| Statement | Calls | Buffers/call | Mean | Rows/call |
| --- | ---: | ---: | ---: | ---: |
| Event page (ids and occurrence counts, which detoast `raw`) | 3,014,362 | 678.2 | 3.62 ms | 98.3 |
| Occurrence expansion of the page | 2,979,663 | 619.7 | 1.23 ms | 0.0 |

That is about 92 calls a minute each, roughly 120,000 buffers a minute, nearly all of them returning nothing.

**After**, on a local PostgreSQL 17 database at those volumes, with 201,148 receipts retained. Each credit call is measured warm, as the second call in its session:

| Credit call | Buffers |
| --- | ---: |
| Idle: nothing due, empty live set (the whole call) | 8 |
| 15 due: selection, verification, 15 receipts, counters once per community, pending rows deleted | 1,424 (3.5 ms) |
| A community holding 150,000 distinct live values locked, plus an independent pending event | 136 to 184 |

- **Before that last change,** the held community cost 152,911 buffers, because the live page scanned for lockable rows.
- **Batches** of 100 credits over 150,000 distinct live values took 24–25 ms each.
- **Under a held xmin horizon** (an old snapshot open for the whole run), 5,050 credits of two communities, 100 a pass on one session: 4–5 ms a pass from first to last. With a counter write per credit, passes grew from 0.02 s to 0.90 s (100 versions of the busy community's row a pass). With the receipt check as an anti-join, a session's generic plan read the community's receipts for each key (127,453 index entries over the run, against none with the per-key probe) and passes grew to 0.81 s.
- **The 15-due call** with a counter write per credit read 1,454 buffers on the same database.
- **The drain** classifies a 1.2M-date series in windows under the 2 s statement timeout.
- **To measure on the dev deployment after the deploy:** the drain and credit statements by queryid, the journal's length, and a pass's time.

## Marketplace account inventory by wallet

A request names up to 50 wallets and one or both networks. Inventory includes former transfer holders and recipients of v1 Issues and NAME registrations through each network's published block. The unfiltered inventory also enumerates accounts with no economic totals.

On PostgreSQL 17.6 with 128 MiB of shared buffers and 16 MiB of session work memory, a single-client replay used 5,493,872 transfer events plus 10,000 Issue and NAME receipts for 1,000 recipients. Three successive plans for one absent Polygon wallet took 7.19–10.07 s (median 9.29 s) and read 175,872–175,925 shared blocks when the query enumerated both parties across the network. Probing the requested addresses took 0.53–2.19 ms (median 0.95 ms), with 13 shared reads on the first run and zero on the two repeats. Shared reads may hit the OS cache. Comparison of both queries returned identical totals, availability flags and ordered page payloads for a miss, a holder, a mixed-network offset page, a past-end page and an unfiltered page with 3,570,840 total accounts.

The partial receipt index occupied 872 KiB for 10,000 receipts. A separate single insert of 10,000 synthetic events (90% transfers, 5% Issues, 5% NAME registrations) into two initially empty copies with the normal event indexes wrote 8,263,191 WAL bytes without the extra index and 8,434,443 bytes with it. These are local single-writer measurements.

## Chain RPC attempts and refusals

The index and serve processes register three counters for RPC reads and observation quality.

- `catalyst_chain_rpc_sends_total{method}` counts each HTTP attempt when handed to the guarded client, including local refusals, retries, errors and cancellations. Methods are `eth_chainId`, `eth_blockNumber`, `eth_getBlockByNumber`, `eth_getLogs`, `eth_getTransactionReceipt`, `eth_call`, `batch` (one attempt for the whole batch) and `other`. The same request can appear in the portal attribution metrics. Use this counter alone for the total. Provider billing units and individual operations inside a batch are outside its scope.
- `catalyst_chain_rpc_refusals_total{reason}` counts classified transport and single-call failures (`credentials`, `rate_limit`, `unavailable`, `log_transport`) and rejected log filters (`range`, `address`, `unknown`). Individual responses in a batch, malformed payloads and dropped futures can end without a classified refusal. The counters carry no endpoint or upstream message.
- `catalyst_index_rpc_observation_drops_total{reason}` counts discarded [RPC observations](services/catalyst/docs/index-rpc-duplicates.md) when the queue cannot accept a record (`queue`) or the input exceeds the observation bound (`oversized`). Treat intervals with drops as incomplete. Only the index process emits observations. The counter stays at zero in serve.

For `eth_getLogs`, transport errors and unclassified HTTP 504 or 524 gateway timeouts count as `log_transport` without holding the URL. The reader checks JSON error bodies for endpoint failures and filter hints before treating a gateway timeout as opaque. Credential and throttling codes retain priority. An explicit range hint can mention plan rate limits without causing a hold.

A wide range can exceed a gateway timeout, client timeout or response size limit. Untyped transport errors, including connection failures, follow the same narrowing policy as opaque refusals. The caller's request budget and a shared 120 s deadline bound each log range read. This allows a 60 s request timeout and one narrower retry. A successful single-block probe can supply that block if the deadline interrupts a later attempt. Without a successful probe, the deadline ends the read in error. For a finite request budget, the error carries any narrowed upper bound so the next pass can retry from the same starting block through that bound. If the deadline interrupts a single-block probe, the retry hint keeps the halved range. LAND transfer repair remembers that hint independently of the live walk while the first missing block stays the same. The 30 s repair limit expires before the 120 s log deadline. Before awaiting logs, the repair saves a halved range for the next attempt. A request-budget error replaces it with the reader's bound. Committing the repair clears it.

Shop's chain-walk supervisor defers new attempts using a failed URL, including solo fallback after a grouped read. The hold lasts 2 seconds for availability failures, 5 for throttling and 30 for credentials. Each delayed attempt adds up to one second of jitter. A later failure can extend a hold. Existing work, other supervisors and independent RPC users continue. The carried budget and checkpoint survive the wait.

**Loopback measurements (2026-12-12).** The `log_range_request_costs` test counts requests received by a local HTTP server on a 10,000-block `eth_getLogs` call. The control used the original reader on the same scripted replies. No provider cost or production failure frequency is inferred.

| Reply | Control attempts | Attempts with classification |
| --- | ---: | ---: |
| Upstream unavailable | 15 | 1 |
| Rate limit exceeded | 15 | 1 |
| Invalid API key | 15 | 1 |
| Persistent unknown refusal | 15 | 4 |
| Width hint of 1,000 blocks then success | 2 | 2 |
| Address count refused, before splitting | 1 | 1 |

After three opaque refusals the reader probes a single block. If that succeeds, the reader can resume narrowing to avoid processing the entire history one block at a time. Explicit range hints retain priority. The caller's hard send budget always applies.

### Shop index RPC cost dashboard

`catalyst_index_rpc_sends_total{indexer,network,phase}` and
`catalyst_index_rpc_refusals_total{indexer,network,phase}` attribute a subset
of the chain counters above. Never add them to the chain totals. A batch
costs one attempt, and a dropped or failed request still counts. Refusals
follow the same classification as the chain counter. For example, a
successful range retry can contribute two sends and one refusal.

| Phase | Attribution |
| --- | --- |
| `group` | One count per shared walk request under `indexer="shared"`, independent of member budgets or group size |
| `solo` | A projection's independent pass, including fallback after a failed group |
| `close` | The projection sending a request during its close after a grouped walk |
| `gate` | Sales and collections prerequisites |
| `seeds` | Collections creation reads during fold |
| `accounting` | Periodic sales accounting |

Shop uses `network="ethereum"` or `network="matic"`. LAND reports
`indexer="land_authz"` with phases `walk` and `repair` and registry labels
`network="ethereum-mainnet"` or `network="ethereum-sepolia"` (`other` for an
unknown registry). The same Ethereum endpoint can appear under two labels.
To include both on mainnet, use `network=~"ethereum|ethereum-mainnet"`.

Portal HTTP requests and database work are
outside these counters. Only the sender counts an attempt when projections
share a response. Each Shop follower increments
`catalyst_index_shared_heads_total{indexer,network}` once per reused head
observation. On Polygon this observation includes the finalized height.

Import or provision the [index runtime dashboard](services/catalyst/docs/index-runtime-dashboard.json)
in Grafana. Select a source scoped to one deployment using the dashboard's
Prometheus selector. The commit panel uses `catalyst_index_commit_seconds` from
pool acquisition through a successful forward commit, including application
work within the transaction. RPC counts are physical attempts. Monetary cost
requires the provider's per-method tariff and billing data.

**Hourly spend in HTTP attempts** shows which phases dominate during quiet
hours. Filter all panels to the same deployment. Wait for two scrapes after
a series first appears before interpreting its rate.

```promql
sum by (network, indexer, phase) (increase(catalyst_index_rpc_sends_total[1h]))
```

**Classified refusals per 100 attempts** helps locate retry pressure.
Check the chain refusal reasons alongside this panel.

```promql
100 * sum by (network, indexer, phase) (rate(catalyst_index_rpc_refusals_total[15m]))
/ (sum by (network, indexer, phase) (rate(catalyst_index_rpc_sends_total[15m])) > 0)
```

**Walk attempts per 1,000 committed projection blocks** compares catch-up
runs with the same enabled projections, source and replay mix. A shared
window contributes blocks once per projection and requests once per send.
This ratio includes failed and idle walks. Intervals with no progress drop
out, so check hourly attempts and publication freshness as well.

```promql
1000 * sum by (network) (rate(catalyst_index_rpc_sends_total{phase=~"solo|group|close"}[15m]))
/ (sum by (network) (rate(catalyst_index_committed_blocks_total[15m])) > 0)
```

## Marketplace sales indexing

The index process records `catalyst_index_sales_transaction_seconds{network,outcome}` from the client's successful BEGIN until commit acknowledgement (`committed`) or the fold dropping the transaction (`abandoned`, including cancellation). Pool waits before BEGIN and server rollback after cancellation fall outside it. An unfinished transaction contributes no sample yet. Inspect `pg_stat_activity.xact_start` for work still open.

`catalyst_index_sales_deferred_receipts_total{network}` counts individual receipt retries that the sales fold leaves for another pass when a rejected batch would start them after the first 120 seconds of transaction work. Each index worker that configures the sales job registers the counter at zero for each enabled accounting network, even when the worker never contends for the lease. Prometheus needs a sample before the first deferral to observe that increase. This counts scheduling decisions even when the fold later rolls back. It excludes normal batched lookups and already running retries. Watch the transaction p95 alongside the deferral rate and the age of unread receipts. The [index alert](infra/monitoring/README.md#index-alerts) `CatalystIndexSalesReceiptsDeferred` warns about repeated deferrals on one network. A sustained backlog can indicate a provider that rejects batches or answers too slowly.

A synthetic Polygon publication in a local debug build used PostgreSQL 18.7 and a loopback RPC with 50 ms per HTTP request. A single block held 102 sales in 101 transactions, including a store mint and an order in the same transaction. The fixture held receipt requests for overlap and applied each result in order. Seven passes on fresh databases measured transaction age at the publication trigger using `clock_timestamp() - transaction_timestamp()`. This excludes the final commit. Reusing opening and creator headers reduced the median from 651.071 ms (648.723–657.287) to 500.022 ms (481.118–577.640). Whole-pass HTTP requests fell from 16 to 10, including a change from seven header batches to one. The final witness and head remained separate reads. All payments and payouts matched the fixture. The shared machine and single-block workload limit the timing comparison. Windows where every receipt occupies a different height can save fewer reads.

The first-purchase repair was measured on PostgreSQL 17.6 with 400,000 synthetic Polygon sales over 365 UTC days, including 80,000 trade bids. One buyer made 240,000 purchases and held 59,400 of the 219,400 distinct first-purchase relationships. On the full set of bid days, the per-relationship public-seller lookup exceeded a 15-second statement timeout. Grouping the raw-seller and payment-beneficiary candidates before resolving their sellers took 4.451 seconds for the same repair, and 0.828 seconds for one day. These are `EXPLAIN (ANALYZE, BUFFERS, TIMING OFF)` execution times for the first-purchase statement alone. The fixture used the existing indexes and rolled each repair back to the same starting data.

A PostgreSQL 17.6 fixture held 200,000 Polygon event rows, with one accepted bid per 1,000 blocks and a mint in each other block. After `ANALYZE`, the fold's ordered lookup for 96 accepted bids between blocks 20,001 and 150,000 scanned 200,000 rows and read 2,273 local buffers in 9.763 ms. The 16 KiB partial index on accepted bids returned those 96 rows in 0.204 ms with 97 local buffer reads.

A local Polygon refold fixture replayed 288 legacy sales in 288 distinct blocks using PostgreSQL and a loopback RPC with successful receipts. Replacing the NFT cursor epoch without a boundary forced a complete rebuild. Each rebuild settled all 288 payments and published in three consecutive passes with 36 RPC requests. Three warmed runs took 90, 88 and 85 ms, excluding scheduling delays. Production history size, provider latency, retries and pass scheduling determine deployment recovery time.

The index process counts forward progress per `indexer` and `network` after
each projection commits. `catalyst_index_committed_blocks_total` includes
replayed ranges, `catalyst_index_committed_logs_total` counts the input logs
offered and `catalyst_index_committed_rows_total` counts what the writer
reports. A shared window counts once per projection. Backfill lanes and
post-publication repairs are outside these counters. For rows per input log,
divide the two rates over the same interval when the log rate is positive.

`catalyst_index_fold_seconds` times a completed fold call including errors,
excluding held and cancelled folds. The p95 over 15 minutes is
`histogram_quantile(0.95, sum by (le, indexer, network) (rate(catalyst_index_fold_seconds_bucket[15m])))`.
`catalyst_index_publication_lag_blocks` samples the gap to the measured head
on successful publications. Check its sample count and cursor freshness
together since a projection unable to publish emits no new lag samples.

**Window timestamps.** Solo walks, shared walks and the RPC side of
`compare-sources` reuse the opening
header's time for trailing logs that lack a timestamp and name its exact
height and hash. The closing header still has to match. A loopback window
read with no checkpoint used two header requests and one log request.
With timestamps omitted and hashes withheld, one distinct log block added
one HTTP batch and 101 distinct blocks added two batches. Supplying matching
hashes removed the batch in the first case and left one 100-header batch
in the second. With two distinct blocks, one batch of two headers
became one batch containing only the earlier header. The HTTP count stayed
the same. Logs with timestamps saved no
requests. These counts exclude setup and publication. Provider billing and
the fraction of windows with a matching untimed last block remain unknown.

**Grouped routing allocations (2026-12-12).** A standalone optimized Rust
fixture routed 10,000 logs to three filters in order. Each log had a
lowercase address, two lowercase topics, a 256-byte data string and both
hashes. A counting allocator measured routing after building the inputs,
including temporary buffers and vector growth. Each filter consumed its
own contiguous vector. The control lowercased and cloned per filter. The
shared router normalized each key once and moved a matching payload to
its final recipient. All three runs gave the same ordered output digests
and allocation counts.

| Matching filters per log | Control allocation calls | Shared router allocation calls |
| --- | ---: | ---: |
| One, rotating across three filters | 140,033 | 38 |
| All three | 360,039 | 200,044 |
| 60% one, 20% all three, 20% none | 162,033 | 40,038 |

These counts exclude RPC decoding and SQL. They measure allocation calls,
not peak process memory or pass latency.

The index process increments `catalyst_index_fold_holds_total` by indexer, network and outcome each time a pass leaves its fold to a later one because a backfill is owed: `held` while the standing publication keeps serving, `expired` when that publication aged past the ready window and was withdrawn. `catalyst_index_nft_backfill_withdrawals_total` counts, by network, the backfill lane windows that wrote rows and so withdrew the publication until their fold.

The index process increments `catalyst_index_sales_repair_failures_total` by indexer and network when a historical sales repair fails. The error log includes the starting block and requests spent. The cursor keeps its last verified boundary.

### Recovery after an accounting input changes

On PostgreSQL 17.6 a Polygon accounting publication contained 600 settled executions in 558 transaction receipts across 203,256 blocks of event history and six UTC days. Each trial rotated the trade-events input epoch in a fresh copy. The timer started before that commit and stopped when the ordinary sales snapshot reopened at block 15,406,255. Input history was already available. The production fold ran with its 96-sale window and a five-second pause between passes.

| Proven sales retained | First cold | Median of five warm | Passes | Receipts / receipt HTTP batches | All RPC requests | Old sale days affected |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Full replay baseline, 0 | 39.862 s | 39.820 s | 7 | 558 / 25 | 99 | 6 |
| 60 of 600 | 37.126 s | 34.267 s | 6 | 505 / 23 | 89 | 6 |
| 300 of 600 | 20.150 s | 19.933 s | 4 | 279 / 13 | 54 | 4 |
| 540 of 600 | 1.480 s | 1.411 s | 1 | 60 / 3 | 14 | 2 |
| Unexplained epoch change, 0 | 40.880 s | 39.972 s | 7 | 558 / 25 | 99 | 6 |

The early, middle and late changes first affected blocks 15,218,397, 15,304,628 and 15,381,864. All receipts succeeded on the first attempt. Scheduler sleeps accounted for 30.019 s of the full warm median and zero in the late case. Simulated receipt-provider time fell from 7.543 to 1.066 s. The remaining elapsed time includes SQL, local RPC, scheduling and bookkeeping. Cold peak sampled RSS per database backend was 25.8–29.6 MiB, including shared mappings. At this scale PostgreSQL scanned the one-row proof table in 0.027 ms and deleted the late suffix of 60 executions with its cascades in 3.898 ms.

**Calibration.** The December 2, 2026 Polygon Shop sales response reported 307,961 entries. The first 100 contained 61 orders and 39 mints, 79 distinct buyers or sellers and 93 transactions in 93 blocks between 98,303,840 and 98,337,715 across two UTC days. The Polygon finalized reference was block 98,339,043 (`0xcf70659aa1c7e9241958c9187c949e0473eed782cb93c03c4b14cc432b15d6d9`). Six repetitions preserved the observed sale mix, block spacing, wallet reuse and transaction grouping with synthetic identities, one collection and deterministic prices. Four public Polygon receipt batches took 187, 501, 378 and 160 ms. The loopback provider repeated these delays for receipt batches and served headers locally. The timings measure recovery per occurrence on this sample. The index process exports replay frequency through `catalyst_index_sales_full_replays_total{network,reason}`. A fresh installation increments `missing_publication` on its first successful fold.

Each cold trial ran separately after restarting a private server and evicting the clone's relation files (zero resident pages and zero Shop blocks in PostgreSQL shared buffers before the trial). Each warm round ran five independently prewarmed clones concurrently on the shared host. All 30 final publications settled 600 executions and agreed on row digests for executions, assets, payments, payouts, day and account aggregates, first purchases, last sales and covered collections.

### Ethereum bid history completion

#### Single-transaction baseline

The Ethereum sales repair reached its last archive window on PostgreSQL 17.6. The production supervisor schedules a single task per sales projection. This refold extends the completing close and pushes back the next pass once. To measure contention on the cursor separately, the benchmark started a second connection that ran an empty forward sales window through `commit_window` as soon as the completing `fold_in(None)` began its forced `ANALYZE shop.sale_event`. Both windows committed. PostgreSQL identified the repair backend as the forward writer's blocker in every contended run. The repair marker read complete and the book contained 24,875 keys after each commit.

| Pre-completion book | Refold | Cursor lock held through commit | Forward commit | Uncontended forward commit | Added time on second connection |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2,087 existing keys, first cold run | 3.405 s | 3.409 s | 3.410 s | 0.009 s | 3.401 s |
| Same state, median of five warm runs | 5.454 s | 5.466 s | 5.457 s | 0.013 s | 5.444 s |
| All keys already current, median of five warm runs | 2.143 s | 2.156 s | 2.153 s | 0.013 s | 2.140 s |

The five warm added times in order were 5.497, 5.444, 4.605, 8.376 and 5.187 s. They subtract the median of five uncontended commits. The cold result uses a separate cold uncontended commit. Before each cold run, the private PostgreSQL instance stopped, the host evicted the database's relation files (zero resident pages measured after eviction), and the instance restarted with zero Shop relation blocks in shared buffers. Other workloads shared the host, particularly during the warm series. The warm median refold exceeded the default 5 s pause between passes. The cold run and already-current control were shorter. The mirror posture uses a 30 s pause. The supervisor starts that pause after its close returns. During lease handover a generation claim also needs the cursor lock. The benchmark timed an extra forward commit; it did not time a lease claim.

**Load.** Ethereum mainnet chain ID 1, blocks 7,270,906 through 26,541,720 inclusive, ending at `0x4bc184209eff4772a9df62b0771f36e3b75f67e33616c0ce9068bbe60d5ab166`. The inputs were `eth_getLogs` on the public Ethereum archive at `rpc.decentraland.org/mainnet`, in consecutive windows of at most 10,000 blocks, filtering ERC721Bid `0xe479dfd9664c693b2e2992300930b00bfde08233` by the three event signatures in `sales_index.rs`. The archive and an independent finalized Ethereum RPC agreed on the ending block hash.

| Ethereum input | Count |
| --- | ---: |
| BidCreated | 35,848 |
| BidCancelled | 5,670 |
| BidAccepted | 2,271 |
| Distinct (NFT contract, token ID, bidder) creation keys | 24,875 |
| Distinct (NFT contract, token ID) creation keys | 11,332 |

The scratch load preserved the logs' positions, keys and payloads, with synthetic block times. To reproduce the projection before completion, first fold all acceptances and the events at or above block 15,665,275. This synthetic upgrade boundary is the block of the creation at zero-based index 32,263 in the 35,848 chronologically sorted BidCreated events (floor of 90% of the count). Then add the earlier creations and cancellations to history. This case inserted 22,788 missing keys and kept all 2,087 existing keys unchanged. The comparison began with the complete projection and wrote zero keys. The final book contained 2,244 accepted, 4,649 cancelled, 2,472 invalidated and 15,510 open rows.

The shared tables included 1M synthetic Polygon mints and 66,000 synthetic Polygon bid creations with their book rows. These are background load assumptions. A read-only count and copy of the catalogue workload fixture supplied 217,358 Ethereum and 5,281,595 Polygon NFT transfers. One additional synthetic transfer before the first bid on each of the 11,332 Ethereum tokens exercised seller resolution. Before completion, `sale_event` held 1,109,789 rows.

**Resources.** Apple M5 Pro, 48 GiB RAM, 128 MiB shared buffers, 4 MiB `work_mem`, default planner costs and the shipped 3,600 s statement timeout. Sampling the repair backend's resident set during the refold gave a cold peak of 96.0 MiB (85.4 MiB above baseline) and warm peaks of 88.5–102.8 MiB for the partial book. The already-current control peaked at 118.2 MiB. RSS includes shared mappings. No parallel worker appeared in the samples. A separate `EXPLAIN (ANALYZE, BUFFERS, WAL)` of the writing statement found 24,875 backward bidder-index probes, 22,631 seller lookups, 1,566 temporary blocks written and 18.1 MiB of WAL.

#### Batched completion

On the same PostgreSQL 17.6 workload, completion reconciled 24,875 Ethereum bid keys in 98 separate transactions. A two-second pass budget allowed multiple pages of up to 256 keys between supervisor pauses. The first, middle and last page lookups used the existing bidder index with both key bounds.

| Competing forward commit | Elapsed | Added over uncontended commit |
| --- | ---: | ---: |
| First page after cold restart | 44.1 ms | 37.2 ms |
| Warm p95, 490 commits | 22.9 ms | 22.5 ms |
| Warm maximum | 66.0 ms | 65.5 ms |
| Maximum across all 588 commits | 98.6 ms | 98.1 ms |

A page notified an available competing writer after acquiring the cursor. The page continued immediately. PostgreSQL identified the repair PID as the blocker on 490 of 490 warm forward commits and 98 of 98 commits in the cold-start run. Each forward commit was followed by the ordinary incremental fold and publication. The cold comparison used the first cold uncontended commit (6.9 ms). Subsequent pages use the median of 50 uncontended warm commits (0.5 ms) as their baseline. The warm p95 pools five complete repairs. A separate generation claim queued behind one page completed in 9.0 ms.

| Cadence and cache | Final window to complete archive marker | Final window to published bid rows |
| --- | ---: | ---: |
| 5 s, first cold run | 6.841 s | 11.924 s |
| 5 s, warm median of five | 0.586 s | 5.650 s |
| 30 s mirror, one warm run | 1.190 s | 31.224 s |

These gate runs used a local archive response, no competing writer, and real cadence sleeps and publication commits. Timing started at the final archive window. Earlier archive catch-up time depends on provider history and the walk's spare budget. The last page completed the archive marker. The next ordinary publication acknowledged the book writes. Cold runs evicted the private database files and began with zero Shop shared buffers.

## Committee event windows

The Polygon committee writer skips the event insert when a verified window
has no matching logs. The cursor still advances and can publish. A statement
trigger in `a_committee_pass_without_new_logs_refreshes_the_publish` rejects
even an insert with no rows while the test checks that publication advances.

A local PostgreSQL 18.7 replay used four windows of 1,024 blocks per pass,
a loopback RPC source and `pg_stat_statements` scoped to the scratch database.
The counts include the walker's verification and publication work.

| Warm pass | SQL calls before | SQL calls after | HTTP requests in both | Event rows inserted in both |
| --- | ---: | ---: | ---: | ---: |
| 4,096 new blocks, no events | 57 | 53 | 22 | 0 |
| 4,096 new blocks, one event every four blocks | 57 | 57 | 22 | 1,024 |
| Head unchanged | 17 | 17 | 6 | 0 |

The dense case exercises the insert path. Real committee history has tens
of events. Production savings depend on how many windows contain none.

## Bids fold (2026-12-05)

**Fault:** the bids fold runs about four times a minute per network. Each
pass re-derived, over all history, two facts that change only on specific
events, and found nothing:
- the open bids with a later acceptance (Polygon 12,842 buffers in an earlier
  capture, 17,397 in this one);
- on Ethereum, the 21,134 bids without a seller, each probed in `nft_event`
  for an earlier transfer (271,933 buffers).

The events-past-the-cursor arm also took the partial bidder index over every
Ethereum key (1,191 buffers), and on Polygon under a generic plan (3,112
buffers, 1.4 s).

**Fix:**
- The acceptances past the cursor are read first, then joined to their
  token's open bids.
- The seller-less bids are revisited only when the walk passed them, a
  transfer was written below the walk or the mark, or their contract stopped
  being owed a backfill: a mark and two trigger-fed queues. Acceptances a
  repair writes below the sales walk are queued by a trigger too.
- The events past the cursor are read as a range of the primary key.

**Method:**
- The arms ran on the development deployment's database as SELECTs,
  read-only, at the sales cursor's `fold_through`, with prepared statements
  under the custom and the generic plan. The before rows of the Ethereum
  seller arm and the whole statement are the 12-04 capture.
- The new statement's idle pass ran on a local copy of that database's
  `nft_bid` (91,320 rows) and bid events (155,585), on PostgreSQL 17, with the
  new objects, the mark at the walk's block and the queues empty, inside a
  rolled-back transaction. An idle pass touches no key, so it reads no
  `nft_event`.

| Arm | Plan | Polygon before | Polygon after | Ethereum before | Ethereum after |
| --- | --- | ---: | ---: | ---: | ---: |
| Events past the cursor | custom | 3 | 3 | 1,195 | 3 |
| Events past the cursor | generic | 3,112 | 3 | 1,191 | 3 |
| Open bids an acceptance dropped | custom | 17,397 | 2 | 1,855 | 2 |
| Open bids an acceptance dropped | generic | | 2 | | 2 |
| Seller-less bids | custom | 46 | marks and queues | 271,933 | marks and queues |
| Whole statement, idle | custom | 17,566 | 24 (1.0 ms) | 276,179 (2.2 s) | 18 (0.2 ms) |
| Whole statement, idle | generic | | 18 (0.2 ms) | | 18 (0.1 ms) |

The acceptances arm joined in one statement took 2,775 buffers on Polygon
under a generic plan, and 1,105 on Ethereum. Reading the acceptances first
fixed both. The work per dirty key is the unchanged per-key statement, about
21 buffers per key on Ethereum and 7 on Polygon: the cost of 100 recent bid
keys over one, on the development database. The first fold after the
upgrade revisits every seller-less bid at or below the walk, and every open
bid with a later acceptance, once, as each pass did before.

## Comparing historical Shop log sources

`catalyst shop compare-sources` reports `totals.rpc_reads` and
`totals.portal_reads`. Each has a `calls` count and cumulative `elapsed_us`
measured with a monotonic clock. One call covers a logical window read.
RPC reads include header checks and timestamp enrichment. Portal reads
include paging and rate limiter waits. Both include failed reads and
retries to reach a common end. Setup, database filter selection and local
comparison are outside the timers. Use `sends` for HTTP counts. A portal's
upstream calls and a provider's billing units are invisible to this client.

For a repeatable comparison, use the same chain, range, projection, window
size and filter fingerprints. Check that the verdict is `equal` and the
expected logs are present before comparing times. A shortened page can
force the comparator to read an RPC prefix again, so the two sides' costs
are coupled. The command does not change production routing.

The 2026-12-12 debug build (`cargo test`, without `--release`) used a local
PostgreSQL scratch database and loopback servers for Polygon blocks 101–400
with three MANA transfers and a 100-block window. The median was calculated
manually from the five samples after one warm-up. The portal limiter allows
1,000 requests per second. Tokio rounds sleeps to whole milliseconds, so
limiter waits account for much of the roughly 2 ms per page. Both cases returned
the same three transfers. These numbers measure fixture behavior. Live
network latency, provider cost and publication time require separate
measurements.

| Portal page limit | RPC requests | Portal pages | RPC window time | Portal window time |
| --- | ---: | ---: | ---: | ---: |
| Full window | 15 | 3 | 1.792 ms | 4.024 ms |
| 10 blocks | 31 | 30 | 4.130 ms | 63.673 ms |

From `services/catalyst` with `CATALYST_TEST_DATABASE_URL` pointing to a disposable PostgreSQL cluster, run
`cargo test --locked -p catalyst-shop --features test-support --lib benchmark_source_windows -- --ignored --nocapture`.

## Marketplace legacy book publication

Local PostgreSQL 17.6 held 1M synthetic Matic shadow rows and 1,000
visible Ethereum rows. With the existing live indexes and projection
write triggers, the cursor-locked full replacement baseline published
an empty Matic book in 39.05 s and replaced 1M existing Matic rows in
56.11 s. The replacement insert took 53.56 s. Each case ran once without
a competing writer and preserved all 1,000 Ethereum rows.

On the earlier single-transaction differential path, the same row counts took 40.71 s for
initial publication and 4.79 s to publish a successor with 10,000 changed
rows, including 1,000 replaced keys. PostgreSQL deleted 1,000 rows and
inserted or updated 10,000. Each case ran once locally without a competing
writer and kept the Ethereum rows. The transaction still scans the
network's visible and shadow rows.

A full local rebuild on PostgreSQL 17.6 replayed 1,792,300 synthetic
Polygon order logs into an initially empty Polygon book while preserving
142,000 Ethereum rows. The result held 1,000,000 Polygon orders, including
69,700 unexpired open orders and 138,000 expired open orders. The fixed
15 s transaction and 120 s pass budgets were active. From opening the
rebuild to acknowledging the book took **120.03 s**. The shared legacy
projection gate was pending for **52.40 s** of that time. Cleanup ended
on pass two at **136.48 s** from opening. This was one local run with a
five-second wait between passes and no competing writer, RPC or extra
transfer history. Deployment timings also depend on the event history,
I/O contention and when the next NFT publication can commit.

The lane increments `catalyst_legacy_order_rebuild_step_timeouts_total`
when a cursor-locked page exhausts its full time budget and
`catalyst_legacy_order_rebuild_restarts_total` when it discards a build
on a changed checkpoint. Both counters carry the network.

## Marketplace order book reads

PostgreSQL 17.6 on Apple Silicon held one million legacy orders (700,000
Polygon and 300,000 Ethereum), 700,000 tokens and 2,000 Polygon collections.
The book held 130,000 stored open orders. Around 2% still had the seller's
ownership proof. `EXPLAIN (ANALYZE, BUFFERS)` used the repository's order
predicates, including LAND rights and catalogue membership. Each value below
is the median of three executions after `ANALYZE`. Other workspace builds
shared the machine.

| Unscoped page of 100 | Before | Indexed | Indexed shared buffers (hit/read) |
| --- | ---: | ---: | ---: |
| Issued ID ascending | 11,270 ms | 1.65 ms | 976/0 |
| Issued ID descending | 8,839 ms | 1.95 ms | 873/0 |
| Cheapest across statuses | 7,771 ms | 2.10 ms | 975/0 |

Both issued-ID directions use the 39.8 MiB token ID index with incremental
sorts for ties. Cheapest uses the 90.4 MiB price and order ID index. The
indexes took 2.75 s and 5.78 s to build. In a single rolled-back 1,000-order
append probe, they added 1,437 shared-buffer reads and 329 WAL full-page
images. That indexed run took 301 ms and produced 3.59 MB of WAL, compared to
12 ms and 0.87 MB in the baseline run, whose page accesses were all cache hits.

For the deepest newest-first open window (25,000), the page took 2,119 ms and
the two capped counts took 965 ms (Polygon) and 328 ms (Ethereum) with the
sort indexes installed. The page accessed 33,293 shared buffers and the counts
40,078 and 29,649. The query still proves ownership across the stored open
rows to fill the window. A trial partial index on open orders by creation time
left the heavy scans in place.

A skewed fixture added 100,000 backed open orders to one of the 200 requested
collections. The legacy leg uses a lateral top-N lookup inside the batched
statement so each index scan can stop at its own cap. The original batched
window had to rank every eligible row before its cut. In PostgreSQL-only
runs with eight clients and 24 reads per case, mean transaction latency fell
from 1,469 to 105 ms for a cap of 25, and from 1,690 to 488 ms for a cap of
5,000. Both shapes returned the same row counts. At the 5,000 cap, the median
`EXPLAIN (ANALYZE, BUFFERS)` fell from 432 ms (22,926 hits, 32,014 reads) to
89 ms (113,323 hits, zero reads).

The concurrent test used the same numbers of orders and tokens, plus 1,200
backed v3 listings in the requested collections. Eight clients used an
eight-connection pool and issued three reads each. The harness called the
Shop request functions directly, including their readiness checks and
response assembly. It sampled checked-out connections every 2 ms to
estimate mean time held per request. The mixed workload was 18 item
batches, three deepest open pages and three issued-ID pages. All 24 reads
in each run succeeded.

| Workload | Reads/s before → batched | Mean connection hold before → batched | Item batch p95 before → batched |
| --- | ---: | ---: | ---: |
| 20 contracts | 7.03 → 47.59 | 1,063 → 142 ms | 1,334 → 228 ms |
| 200 contracts | 2.30 → 17.49 | 3,370 → 432 ms | 3,634 → 626 ms |
| Mixed (200-contract batches) | 2.55 → 7.57 | 2,754 → 483 ms | 3,836 → 202 ms |

The 200-contract case took one local candidate statement per batch where
it had taken 400. Both implementations returned identical results at the
same cap of 5,000 per contract. The three deep pages in the batched mixed
run completed in up to 2.97 s. These are synthetic measurements without
HTTP transport time. The current request path uses the indexes and batching
without a book-result cache.

### Open price and expiry index (2026-12-03)

**The fault.** On the dev database, the v1 catalogue's default page (`first=24`, cheapest) took 8.6 s for its rank statement. Of that, 7.45 s went to the price prefix: the 2,049 cheapest unexpired open orders, read from `legacy_order_open_price_idx` (`(price) WHERE status = 'open'`).
- Expiry was a heap filter. The scan fetched and rejected 14,700 expired orders that were still `open`.
- It read 13,688 shared blocks (107 MiB) to keep 2,049.

**The fix.** `legacy_order_open_price_expiry_idx`, on `(price, expires_at) WHERE status = 'open'`, moves `expires_at > now` into the index condition. An expired order then costs no heap fetch.

**Method.** I measured on a restore of the dev database's December 2 copy: PostgreSQL 17.6, 128 MiB shared buffers, 1,165,458 legacy orders (221,056 open, 150,408 of those expired), a 322 MB heap. The rank statement was the captured one, with a fixed clock. Its files were evicted from the OS cache before each cold run.

| Rank statement | Before | After |
| --- | ---: | ---: |
| Price prefix scan, cold (reads / hits) | 2,037 / 6,554, 130 ms | 1,419 / 661, 79 ms |
| Price prefix scan, warm (hits) | 8,591, 3.2 ms | 2,080, 1.3 ms |
| Expired rows fetched and removed | 6,524 | 0 |
| Whole statement, cold (reads / hits) | 5,818 / 20,293, 298 ms | 5,200 / 14,400, 223 ms |
| Whole statement, warm (hits) | 26,111, 26.5 ms | 19,600, 22.8 ms |

**Results didn't change.** The three pages (24 from 0, 1,000 from 0, 24 from 500) were identical. So were the frontier price, the number of orders at it (six), and the 2,043 prefix orders strictly below it. Which six orders fill the frontier can differ, since the index orders equal prices by expiry. The page never depends on them: only prices strictly below the frontier prove it.

**Size.** The index is 6.8 MiB (the price-only one is 4.9 MiB). It built in 0.34 s with the heap cached.

## Catalog legacy listing aggregation

A PostgreSQL 17.6 fixture held 1,000,000 legacy orders, including 18,867
open ones with seller ownership on Ethereum and Polygon, and 20,000 items
over 2,000 collections. The listing SQL joined ownership and item
identity, computed prices and counts, and capped the page at 20.
The legacy leg of a cheapest page took 234–375 ms in three single-session
runs and averaged 345 ms with eight clients and varying offsets. A
listing-dependent newest page (`isOnSale=true` on the fixture's resale
rows) took 322–448 ms and averaged 323 ms with eight clients. A newest
page without a listing predicate uses the page-first shape and took
10.5–12.7 ms. Its eight-client run averaged 21 ms with varying offsets.

V1's memo preflight reads publication and the next expiry on each
network. The index-only expiry lookup and cursor join took 0.068–0.209 ms
and averaged 0.149 ms with eight clients. A memo miss uses the applicable
listing query. These measurements exclude the v3 leg, the other readiness
checks and HTTP transport.

## NFT listing publication and page reads

A warm PostgreSQL 17.6 pool measured 20 Polygon folds at each latency.
Each fold committed a change to one ownership row, recorded the fold, waited
for two simulated successful head RPCs, and committed its publication.
The timing starts when the fold commit returns and ends when publication
returns. The benchmark serializes both RPCs to give an upper bound on
their latency contribution at each fixed delay. The walk sends Polygon's
two head reads together. The table describes the serial benchmark only,
and places no bound on production latency or failed requests.

| Delay per RPC | Median gap | p95 gap | p95 gap / 5 s |
| ---: | ---: | ---: | ---: |
| 0 ms | 0.60 ms | 0.79 ms | 0.02% |
| 25 ms | 55.75 ms | 57.16 ms | 1.14% |
| 100 ms | 205.87 ms | 207.25 ms | 4.15% |
| 250 ms | 506.89 ms | 507.89 ms | 10.16% |

The last column estimates the fraction of independent reads hitting the
window if a write-producing fold runs every five seconds. The deployed
rate depends on RPC latency, the pass cadence and which projections the
fold writes. The per-network publication-check and refusal counters use
`route="nfts"` for order-dependent NFT pages.
`catalyst_shop_nft_optional_land_read_failures_total` counts failed optional
LAND snapshot reads by network. Mixed pages can still return NAMEs and
collections when these reads fail.

On the same PostgreSQL version, a warm `EXPLAIN (ANALYZE, BUFFERS, TIMING OFF)`
of the bound page query used 32,000 tokens for one Polygon owner, 4,600
backed v3 listings, 4,450 open legacy listings, a wearable category and
`isOnSale=true&sortBy=cheapest&first=24`. Three executions after the first
pass took 210–220 ms for the epoch-to-milliseconds sort and 211–221 ms for
the stored `timestamp(3)` sort. Both plans drove each candidate's listing
lookup from `trade_assets_erc721_token_idx` and sorted at most one matching
trade per token in this fixture. The timestamp sort also leaves the
`(signer, created_at DESC)` index order available to the planner.

### Newest Ethereum NFT browse (2026-11-27)

On PostgreSQL 17.6 on Apple Silicon, a synthetic fixture held 3.5M NFTs,
102,000 items, 5,100 collections, 92,000 LAND and estate rights and 368,000
LAND authorization events. The page and capped count for `first=24`
were executed together from exact prepared SQL with forced generic plans
over 20 warmed repetitions.

| `/v1/nfts` | First before / after | p50 before / after | p95 before / after | Max before / after |
| --- | ---: | ---: | ---: | ---: |
| Ethereum | 698 / 346 ms | 685 / 261 ms | 1,157 / 302 ms | 1,198 / 304 ms |
| Polygon | 189 / 125 ms | 168 / 117 ms | 211 / 155 ms | 297 / 182 ms |

`EXPLAIN (ANALYZE, BUFFERS, SETTINGS)` showed the Ethereum LAND page doing
92,000 first-transfer lookups and joining token details before limiting.
Newest unfiltered pages still rank by those first transfers and attach
details only to the top LAND window. The unfiltered capped count reads
NAMEs first and can reach the cap before visiting the collection and
LAND legs. The paired pages and totals returned identical rows. Separate
v3 order enrichment of the 24 Ethereum tokens took 0.2–0.8 ms. The
eight Ethereum runs in a mixed four-client probe had a median of 362 ms
and a maximum of 399 ms. These are local SQL timings.

### NFT fold custom plans (2026-12-03)

The NFT fold counts the keys a pass touched before it picks its join
strategy. Measured on the dev database: PostgreSQL 17, 8,530,159
`shop.nft_event` rows, both networks' NFT cursors folded at their last
block.

| The pre-count | Calls | Time | Shared blocks |
| --- | ---: | ---: | --- |
| As run since 2026-10-19 (`pg_stat_statements` at 19:33Z) | 585,089 | 1,406 ms mean | 574.5 MiB read per call |
| Generic plan (`force_generic_plan`), one run | 1 | 17.5 s | 290,267 read (2.27 GB): a sequential scan of every row |
| Planned for its values, a 60-block Polygon pass, first and second run | 2 | 0.13 / 0.07 ms | 3 hit, none read |
| Planned for its values, a 60-block Ethereum pass, first and second run | 2 | 0.10 / 0.07 ms | 6 / 3 hit, none read |

Planned for its values, the count seeks `nft_event_pkey` on
`(network, block_number > since)`. The generic plan cannot see `since`.
It estimates 1.2 M rows and scans the table. Ethereum's plan for its
values is estimated at 278,354 rows for those 60 blocks, because the
`block_number` histogram spans both chains' block numbers.

The fold now runs every statement in its transaction with
`plan_cache_mode = force_custom_plan`.

### On-sale NFT reads (2026-12-03)

These are `/v1/nfts` reads with `isOnSale=true` in the shapes the Shop sends, measured on the dev database with read-only statements. Each statement is the route builder's, run as a prepared statement with its values. Run 1 and run 2 were back to back.

The owner is the seller with the most open legacy orders (1,409).

| Read | Before: run 1 | Before: run 2 | Scoped: run 1 | Scoped: run 2 |
| --- | ---: | ---: | ---: | ---: |
| Account, owner + on sale, no category | 23.3 s, 48,433 blocks read | 6.2 s, 20,958 read | 4.0 s, 14,765 read | 0.48 s, 2,737 read |
| My Items, owner + wearables + on sale | 2.5 s, 8,419 read | 2.6 s, 980k hits | 0.60 s, 8 read | 0.47 s, 110k hits |
| LAND browse, `isLand` + on sale, recently listed | 5.7 s, 20,302 read | 1.15 s, 4,012 read | 1.16 s, 2,520 read | 0.15 s |
| NAMEs, `category=ens` + on sale | 1.1 s, 693 read | 1.0 s | 0.21 s, 1,550 read | 0.10 s |

### Account on-sale rows (`shop.account_listing_token`, `shop.account_listing_offer`)

**Fixture and method.**
- A local PostgreSQL 17 cluster with 986,211 token rows and 497,747 offer rows. Its synthetic sellers are:
  - 1,409 legacy orders;
  - 825 v3 + 300 legacy;
  - 100,000 qualifying, below and at the cap;
  - 100,000 with 90% excluded: expired, in flight above the NFT fold, or behind a stale trade cursor;
  - verdicts above the trade fold;
  - a 16,384-offer token;
  - a 90% expired prefix;
  - 1,000 tokens × 100 offers;
  - LAND custody behind 50,000 newer venue rows.
- The statements are the reader's own: the scalars, then the page with them bound. They ran after the pruner (watermark one minute before the page clock), with `max_parallel_workers_per_gather = 2`.
- Each run follows a PostgreSQL restart and a file-cache eviction.
- The estimate charges the busiest process's shared reads at 0.18 ms (median) and 0.61 ms (worst) per read, the miss latencies observed on a cloud deployment, plus execution time. The machine was loaded during these runs (load average 30–80), which inflates execution time. Reads are the stable measure.

| Seller | Workers | Reads (scalars + page) | Busiest process | Worst ms (median) |
| --- | ---: | ---: | ---: | ---: |
| 1,409 legacy orders | 0 | 6 + 29 | 29 | 55 (40) |
| 825 v3 + 300 legacy | 0 | 6 + 27 | 27 | 37 (23) |
| 100,000 qualifying | 2 | 6 + 1,733 | 599 | 514 (254) |
| 100,000 with 90% expired | 2 | 6 + 1,321 | 559 | 537 (294) |
| 100,000 with 90% in flight | 2 | 6 + 1,941 | 655 | 469 (185) |
| 100,000 behind a stale trade cursor | 2 | 5 + 2,122 | 782 | 607 (268) |
| verdicts above the trade fold | 0 | 6 + 73 | 73 | 93 (59) |
| 16,384-offer token | 0 | 6 + 10 | 10 | 35 (28) |
| 90% expired prefix first | 2 | 6 + 1,171 | 421 | 666 (482) |
| 1,000 × 100 offers, last live | 0 | 6 + 1,070 | 1,070 | 1,093 (630) |
| 1,000 × 100 offers, none live | 0 | 6 + 2,097 | 2,097 | 1,862 (957) |
| custody key behind 50,000 venue rows | 0 | 6 + 9 | 9 | 65 (59) |

**The levers each change** (same fixture, serial):
- **Pruner:** 100,000 with 90% expired goes from 1,746 reads to 1,321. The expired prefix goes from 3,903 to 1,171.
- **Packed probe index:** the 16,384-offer token goes from 764 reads to 10. 1,000 × 100 with the last offer live goes from 5,166 to 1,070.
- **Parallel total:** the busiest process reads 34–42% of the walk.
- **Named limit:** 1,000 tokens × 100 offers with none live reads every token's offers in the leader. An unloaded run measured it at 1,915 reads, about 1.27 s at the worst latency.

**Writer.** Thirty interleaved pairs per write, with the capture triggers off, then on. Added ms, p50 / p95:

| Write | Added |
| --- | ---: |
| legacy price edit, 1,409-order seller | 3.3 / 6.8 |
| v3 price edit on a 16,385-offer token | 3.1 / 9.1 |
| v3 offer delete, reinsert | 3.1 / 9.2, 2.4 / 3.4 |
| transfer away and back | 1.2 / 7.7, 0.8 / 1.4 |
| cancellation insert, delete | 2.4 / 8.1, 2.2 / 3.0 |
| verdict update | 3.5 / 17.9 |
| two-leg trade insert, delete | 4.3 / 10.8, 2.3 / 3.2 |
| Ethereum collection URN change, 1,000 referenced wearables | 14.8 / 22.4, 12.7 / 29.3 |
| 8,192 listed NFT rows in one statement (5 pairs) | 1,272 / 3,020 |
| 8,192 unlisted NFT rows in one statement (5 pairs) | 264 / 381 |

- **Commit work:**
  - ordinary writes: 1–6 ms and 166–937 shared buffers;
  - the URN change: 14–28 ms;
  - the two bulk rewrites: 890 and 163 ms.
- **Blocking.** One commit was held two seconds after its commit phase, its identities held. Meanwhile an unrelated commit on the same network took 16.0 ms against a 16.5 ms baseline, and one on the other network 10.7 ms against 15.2 ms.

**Network-wide writes and the recompute job (2026-12-07).** A transaction past 4,096 captured rows, or 256 collections in its closure, marks its networks dirty instead of recomputing in its commit. Account reads of a dirty network use the exact reader until the leased job's pass has recomputed every key in bounded pages.

- **Fixture.** A local PostgreSQL 17 database, synthetic apart from the trades.
  - **Polygon:** 157,686 trades copied from a local fixture; 6,300 collections; 4.9 M tokens with their transfer events; 69,999 open legacy orders (70,000 keys). Two sellers hold 1,409 and 1,100 of those orders.
  - **Ethereum:** 200 collections with 50,000 tokens, 30,000 NAMEs, 90,000 LAND parcels with their rights and transfer events, and 4,000 open orders.
- **Method.**
  - Each writer runs as one transaction, as its indexer does.
  - Meanwhile another session inserts a two-leg v3 trade on the most-listed token every 250 ms. Each insert is timed from BEGIN to COMMIT on the server.
  - The writer's `pg_locks` are sampled every 100 ms.
  - The pass runs the job's SQL steps, alongside the same inserter and a loop of the exact reader. The loop reads the Account page of five sellers: the two above, an Ethereum seller with 10 orders, and two with 2 each. It is a debug build with a warm cache.
  - "Before" is the same database at the previous design, which recomputed everything inside the source commit.

| Writer (one transaction) | COMMIT before → after | Advisory locks, peak | Concurrent trade insert, max |
| --- | ---: | ---: | ---: |
| Trade rewind (`folded_block = -1` on every Polygon verdict) | 299.5 s → 4.5 ms | 1,296 → 0 | 292.8 s → 32 ms |
| Trade refold (every Polygon verdict rewritten) | 407.6 s → 2.3 ms | 1,296 → 0 | 400.9 s → 25 ms |
| Full NFT and order fold, Polygon (`since = None`) | 480.4 s → 6.9 ms | 6,300 → 0 | 442.9 s → 42 ms |
| LAND rights rewrite, 90,000 parcels (Ethereum) | not run → 2.4 ms | 0 | 23 ms |

Without triggers, the same writers commit in under 1 ms, and the concurrent inserts take 11–13 ms at the median.

**Same-value LAND rights updates (2026-12-08).** An update of `land_authz.token_right` that leaves `token_address`, `token_id`, `owner` and `updated_block` as they were now captures nothing. Before, it captured every row it touched, so a backfill of another column overflowed past 4,096 rows. The method:
- One transaction ran `UPDATE land_authz.token_right SET estate_size = estate_size` over 99,000 rights, every tenth unowned, with capture on.
- It ran on a local PostgreSQL 17.6 with 128 MB shared buffers. The table was vacuumed before each run, and each transaction was rolled back.
- Each body ran seven times, interleaved, after a warm-up round.

| Capture function | Its trigger time, median (min–max) | Per row | Captures |
| --- | ---: | ---: | ---: |
| before | 160 ms (111–187) | 1.6 µs | 4,096, then an overflow that turns Ethereum dirty at commit |
| with the guard | 93 ms (82–111) | 0.9 µs | none |

- Before, the function wrote one capture per row up to the bound. Past it, each row returned at the overflow check.
- The statement times overlap and do not separate the two: 1.0–1.9 s with no listing trigger, 1.2–2.0 s with the guard and 1.0–2.1 s before. The table's other triggers fire in all three, and other test runs shared the database.

**The pass after each write.** On Polygon, the pass walks 70,000 keys in 71 pages of at most 1,024 keys and 256 collections each.

| Pass after | Pass | Page statement p50 / p95 / max | Page commit p50 / p95 / max | Trade insert p50 / p95 / max | Exact reader p95 (1,409 / 1,100 orders) |
| --- | ---: | ---: | ---: | ---: | ---: |
| rewind | 53 s | 116 / 937 / 1,648 ms | 375 / 521 / 922 ms | 17 / 26 / 592 ms | 272 / 124 ms |
| refold | 76 s | 117 / 686 / 1,475 ms | 725 / 885 / 1,008 ms | 19 / 27 / 780 ms | 253 / 116 ms |
| NFT fold | 74 s | 160 / 1,129 / 2,333 ms | 580 / 758 / 1,223 ms | 21 / 28 / 856 ms | 371 / 160 ms |
| LAND rewrite (Ethereum: 4,000 keys, 4 pages) | 2.3 s | 483 / 483 / 524 ms | 248 / 248 / 280 ms | 17 / 19 / 24 ms | 300 / 142 ms |

- **The slowest page statement** is the same page in every pass: 1,024 keys in 227 small collections, at 1.5–2.3 s. Its cost is the trade probe, which reads every sent leg with each key's token id, in any collection. Token ids repeat across collections (item 0's tokens are 1, 2, 3… in every collection: the id "1" has 2,592 sent legs here). Run alone over the pass's pages, the probe reads 38 k legs at the median page, 497 k at p90 and 1.28 M at most, and 9 pages read more than 300 k. The 1.28 M-leg page reads 5.9 M buffers in 1.5 s.
- **Trade inserts.** An insert waits at most for the commit of the page that holds its collection. The worst waits were 0.6–0.9 s, and the p95 stayed under 30 ms.
- **Overflowing writers.** A page holds its network's row `FOR SHARE` (`account_listing_pass_current`) until it commits. A writer that overflows on that network takes the row `FOR UPDATE`, so it waits for the page in progress, statement and commit: up to 3.1 s here. A writer within the bounds never waits for it (a REPEATABLE READ commit phase takes the row `FOR SHARE` too).
- **The exact reader.**
  - With no pass running, the two large sellers read at 278 and 124 ms p95 (360 ms max), and the small sellers in under 4 ms.
  - During a pass, the large sellers' p95 is 253–371 ms.
- **Largest closure per page:** 256 collections (the bound), with 92 at p95. The largest signature set, in the build, was 7,945.
- **The build** shares the pages. It covers 74,000 keys on both networks in 75 pages and takes 54 s. Its page commits take 422 / 665 / 782 ms (p50 / p95 / max). At the previous design, the Polygon side alone took 10–12 minutes, and the 60 s statement timeout cancelled one of its pages.

**Two plans fixed by these runs.** A page recomputes every key of its collections, so a per-key cost that ordinary writes never noticed adds up over a page.
- **`account_listing_offer` had no index on the key alone.**
  - The commit phase's join for identity and tighten keys scanned the whole primary key once per key. That key leads with the seller, and it is 54 MB here.
  - After the NFT fold changed the owners of 2,509 listed tokens, the pass committed pages in up to 15 s, and one trade insert waited 9.2 s.
  - `account_listing_offer_key (network, contract, token_id)` now serves that join, the page's existing-offers capture and the pruner. With it, the same owner change commits its pages in at most 0.9 s.
  - Every statement that reads the table was planned on this fixture with the index and without it, on the same statistics, in seven rounds each (past the switch to generic plans). The commit phase's key joins, the page capture, the tighten, the pruner's delete and the v3 winner lookup move to the index. Each runs at the same median or faster (the page commit's key join: 45–54 ms → 28–36 ms; the pruner's batch: 85 ms → 18 ms). The exception is the winner lookup on a token with 5,000 offers by one seller: it reads the same 5,000 rows 0.4–0.9 ms slower. The reader's page statement and offer probe keep their plans.
- **A page's trade probe went by the collection.**
  - For a collection with 26,619 sent legs, the planner read every leg for each key: 4.9 M buffers and 2.5 s per page.
  - Probing by token first, then each asset by its id, takes 71 k buffers and 75 ms on that page, whose token ids are unique. Its cost follows the legs that share each key's token id instead: up to 1.28 M legs on a page (the slowest page statement, above).

**Time in fallback.** A dirty network is read exactly from its overflow's commit until its pass finishes. That window is:
- the wait for the job, at most `RECOMPUTE_INTERVAL` (30 s);
- then the pass: 53–76 s for Polygon's 70,000 keys here.

A write that overflows during a pass makes the next pass repeat it. A rewind and the refold that follows it are two overflows, about 1.5–2 minutes of fallback together.

The expected share of time in fallback is about (overflows per day) × 90 s / 86,400 s: roughly 0.1% for each daily overflow. During a window, every Account page of that network costs what the exact reader costs. Here the two large sellers read at 253–371 ms p95. On the dev database, the 1,409-order seller took 4.0 s on a cold first read and 0.48 s on the next ("On-sale NFT reads (2026-12-03)", Scoped).

Production's overflow frequency is still to be measured: the growth of the trade indexer's `reorg_rewinds`, the full folds per day, and the captured rows and collections per writer transaction.

**Before.** `on_sale` held every listed token: 75,764 of them, from all 73,154 open, unexpired legacy orders and 2,624 v3 listings.
- An owner's read probed `nft_pkey` once per listed token to find the owner's: 74,170 probes in the count and again in the page. That cost 32,597 + 14,609 blocks read on run 1.
- The LAND and NAMEs reads spent most of their time in `v3_listed`, which checked 19,298 public listing legs (3.9 s and 5.5k blocks read cold for LAND), and in the `nft_order` sequential scan (13,716 blocks).

**Scoped.** These runs use the existing indexes only.
- The owner's read probed `nft_pkey` 1,409 times.
- Its run 1 still read `shop.nft_order` sequentially (8,886 blocks, 95 ms).
- It read `trade_listing_legs` by kind and date for `v3_listed` (4,205 blocks, 2.7 s): the signer filter skips the per-leg verification but not the scan.

**The open-orders index.** `nft_order_open_seller_idx`, on a local copy of the dev database's `shop.nft_order`:
- The copy holds 85% of the 352,551 rows: the read-only copy stopped at the session's 120 s bound.
- The heap is 95 MB with every page all-visible, as on the dev database (14,308 of 14,308 pages).
- Cold runs evicted the database's files from the OS cache first.

| `on_sale`'s legacy part | Existing indexes, cold / warm | With the index, cold / warm |
| --- | --- | --- |
| one owner (1,386 open orders) | sequential scan: 12,166 blocks read, 62 ms / 12 ms | index-only scan, no heap fetches: 34 blocks read, 1.0 ms / 0.2 ms |
| the LAND registries | `nft_order_open_idx`: 88 blocks read, 6.9 ms / 0.1 ms | unchanged |
| the NAME registrar | `nft_order_open_idx`: 388 blocks read, 18 ms / 0.4 ms | unchanged |
| unscoped | sequential scan: 12,166 blocks read, 70 ms / 13 ms | unchanged (the planner keeps the scan) |

The index is 34 MB on the copy, against 13 MB for `nft_order_open_idx`. It covers every open order, expired ones included (214,371 of the copy's 299,692).

### On-sale page of every seller (2026-12-07)

`/v1/nfts?isOnSale=true` with no owner and no other filter, on the dev
database (PostgreSQL 18, `shared_buffers` 909 MB, `work_mem` 4 MB, synchronous
I/O), with read-only statements.

**Before: the live reader.** The request answered 503 at its 10 s bound on
every call. Its one statement, run alone:
- `v3_listed`: 2,931 rows, 141k buffers, 0.77 s.
- `on_sale`: 75,807 listed tokens, 148k buffers, 1.17 s.
- The capped total probed `nft`, `collections`, `items` and `nft_order` for each of 73,703 rows: 1.21 M buffers, 3.6 s warm.
- The page read every candidate again: 1.45 M buffers, 2.9 s warm.
- In all: 2.66 M buffers, 20.8 s cold (54k reads), 6.5 s warm.

**After: the Account rows.** `shop.account_listing_token` had 2,904 pages
(23 MB), 75,827 rows and 73,703 rows on sale. The statements are the reader's
own, rendered with its values and run as prepared statements. No signer's
index had moved past the trade cursors, so the signer arrays were empty.

| Statement | Plan | Buffers | Time |
| --- | --- | ---: | ---: |
| Scalars | | 24 hits | 0.7–0.9 ms |
| Page and total, first shape: a page scan and a total scan | the page: an index-only scan of all of `account_listing_token_page` | 2,567 reads, 2,929 hits | 1,175 ms |
| One scan, the offer probe inside it | a bitmap scan of all of `account_listing_token_page`, then the table | 5,349 hits | 123 ms warm |
| One scan, the probe above `OFFSET 0` (shipped) | the table's sequential scan | 2,904 hits, 808 temp blocks | 124–134 ms warm |
| The same, with the table out of shared buffers | the table's sequential scan | 2,904 reads in 60 ms, 808 temp blocks | 188 ms |
| Sequential scan of the table, cold (the same day) | | 2,904 reads | 252 ms |

- **The first shape's cost was the access path.** A full index scan reads one leaf page at a time: 2,567 reads in 1.05 s, 0.41 ms each. A sequential scan reads ahead: 87 µs a page.
- **The shipped shape keeps the sequential scan.** It selects `kind`, which no covering index holds, so the index paths must also read the table. Its own columns' filter, below `OFFSET 0`, costs the scan at 9,094, against about 11,000 for the bitmap index scan alone.
- **Windows.** `first=24&skip=0`, `first=100&skip=900` and `first=24&skip=976` took 124–134 ms: the scan and the sort cost the same in all of them.
- **The temporary file.** The 73,703 rows on sale take 6.4 MB, past `work_mem`. Writing them took 8 ms, and reading them back 2 ms.
- **Cold.** With the table out of shared buffers, the statement took 188 ms. Its 2,904 reads took 60 ms, about 21 µs each, so the operating system's cache probably held them. From disk, at the 87 µs a page of the cold scan, it would be 252 ms of reads plus 130 ms of work: about 0.38 s. The hydration of 24 keys took 44.8 ms cold (72 reads) for the Account page. A cold Account call took 0.33 s end to end with its page statement at 1 ms.
- **The revisit point** is about 5,000 table pages, at about 130 µs a page cold plus 0.33 s for the rest of the call. The arithmetic is in DATABASE.md, under the Account on-sale rows.

**Signer bumps.** A row finds its seller's bumped venues with `array_position` over its network's list of signers whose index moved past the trade cursor, so each row walks the list. The statement was rendered with the trade cursors forced behind and N signers per network that match no seller (the worst case), on the same 75,826 rows:

| Signers per network | Statement | Timed runs |
| ---: | ---: | --- |
| 0 | 137 ms | 203 / 619 / 212 ms |
| 100 | 405 ms | 469–476 ms |
| 1,000 | 2,785 ms | 2,788–2,858 ms |
| 3,000 | 7,637 ms | 8.0–8.4 s |

- About 2.7 ms a signer on this table. The trade events hold no signer index bump on either network, in all history, so the list has been empty.
- Past 16 signers on either network (`LISTED_SIGNER_LOOKUP`: at that rate, about 43 ms more), the page joins the signers instead (below).

**Past 16 signers (2026-12-08).** The same method on 75,799 rows (3,585 pages), PostgreSQL 18.6, `random_page_cost` 4,
`work_mem` 4 MB. Each cell is one `EXPLAIN (ANALYZE, BUFFERS)`'s execution time, then three client-timed runs. First, at
about 11:20Z, three shapes: the lookup, a binary search, and a hash join of the table's rows with
`unnest(callers, bits)` below the `OFFSET 0` fence:

| Signers per network | Lookup: `array_position` | Binary search: `width_bucket` | Joined below the fence |
| ---: | ---: | ---: | ---: |
| 0 | 134 ms (205–209) | 143 ms (208–228) | 170 ms (230–356) |
| 16 | 182 ms (253–281) | 162 ms (225–227) | 174 ms (230–231) |
| 100 | 407 ms (466–487) | 204 ms (288–290) | 166 ms (237–238) |
| 1,000 | 2,631 ms (2.80–3.11 s) | 692 ms (873–889) | 318 ms (407–456) |
| 3,000 | 7,637 ms (2026-12-07) | 1,775 ms (2.15–2.19 s) | 266 ms (653–656) |
| 10,000 | not run | 5,418 ms (6.7–7.1 s) | 384 ms (1.39–1.49 s) |

- `width_bucket` is still linear. `bytea[]` elements have variable length, so PostgreSQL walks the array element by
  element to each midpoint, and so do the subscripts.
- The joined shape is flat. Below the fence it cost 36 ms more than the lookup with no signer (170 ms against 134 ms).

The shipped joined shape joins the rows that pass the fence, above it. It was measured at 14:19Z under both plan
cache modes: the runtime's prepared statements may turn generic after five executions, and a generic plan estimates an
`unnest` of a parameter at 10 rows whatever its length.

| Signers per network | Statement | Plan cache mode | Execution | Client-timed |
| ---: | --- | --- | ---: | --- |
| 0 | lookup | custom | 147 ms | 202–203 ms |
| 16 | lookup | custom | 190 ms | 244–249 ms |
| 17 | joined | custom | 155 ms | 206–210 ms |
| 17 | joined | generic | 164 ms | 210–211 ms |
| 1,000 | joined | custom | 234 ms | 410–538 ms |
| 1,000 | joined | generic | 164 ms | 336–350 ms |
| 10,000 | joined | custom | 296 ms | 1.56–1.76 s |
| 10,000 | joined | generic | 178 ms | 1.41–1.51 s |

- **Plans.** Every plan reads the table by its sequential scan. The generic ones hash both lists (hash left joins).
  The custom ones hash both lists at 17, hash the fenced rows at 1,000 (hash right joins), and at 10,000 merge on
  the seller, after a sort of the 73,672 fenced rows that goes to disk (8.9 MB). None joins a list by a nested loop.
- **Parity.** 144 real sellers with rows on sale by v3 only, plus 1,000 synthetic signers, sorted together, every
  venue bit set. The lookup and the joined shape, under each plan cache mode, gave byte-identical rows on the windows
  24/0 and 100/900 and the same total, 70,777. With no bit set the total is 73,672 on both shapes, so the bumps do
  change the answer. No seller value was printed: the rows were compared by checksum.
- **What the tables cover.** The page statement alone, fed synthetic arrays as text literals. The client-timed runs
  grow past the execution with the arrays: psql sends about 1 MB of text at 10,000, which the server parses, where
  the runtime binds them binary. They leave out the scalars statement, whose grouped read of the bumps grows with the
  trade events. Through the code path (the scalars, then the page, bound binary), on a local PostgreSQL 17.6 with
  the plan test's 30,000 rows and that many signer events per network, eight calls each: 12–21 ms with no signer,
  14–19 ms at 17, 22–34 ms at 1,000 (the scalars alone 7.9 ms) and 96–150 ms at 10,000 (the scalars alone 76 ms).
- **So** the page statement stays under 1 s client-timed up to 1,000 signers per network. At 10,000 it took 1.4–1.8 s
  through psql: past the 1 s goal, and far under the 10 s bound at which the exact reader answers 503.
- **Shapes.** The larger network's count picks one. Up to 16 (`LISTED_SIGNER_LOOKUP`), the lookup: the common case,
  none, keeps its statement and plan. Up to 10,000 (`LISTED_SIGNER_CAP`, the largest measured), the joined shape for
  both networks. Past that, the exact reader, counted with reason `signers`.

**Known limits.** These shapes still take the exact reader:
- `first=0`, and any window with `first + skip` past 1,000. `first=24&skip=1000` took 5.6–6.7 s warm (24.3 s cold), and `skip=5000` 5.8–6.5 s. Ordering those pages like the projection (the chain and kind after the token) cost the same within noise.
- Any explicit sort but the default. Through the route, one call each: `sortBy=cheapest` answered 503 at the 10 s bound (10.4 s), and `sortBy=recently_listed` answered 503 at 10.2 s (an earlier call: 200 in 9.9 s). `name` and `recently_sold` read exactly too. `sortBy=newest` is the default sort and reads the rows.

No Shop page sends these unscoped shapes: each of its `/v1/nfts` reads is scoped by an owner or tenant, a category, a LAND filter or a contract.

### Catalog legacy listings from the Account rows (2026-12-07)

**The writers' cost of pricing the rows.** The row trigger
`account_listing_token_legacy_order` reads the token's `shop.nft_order` row
by its primary key whenever the refresh writes `legacy_expires_ms`: once on
an insert and twice on the upsert's update path (its `BEFORE INSERT`, then
its `BEFORE UPDATE`). It was measured on a local PostgreSQL 17 database:
- 20,000 tokens of one seller, each with its open legacy order;
- 300,000 other orders, so the primary key has a realistic depth;
- each statement run as `EXPLAIN (ANALYZE, BUFFERS)` in a transaction then
  rolled back, three rounds with the trigger and three with it disabled.

| Writer | With the trigger | Without | Per row |
| --- | ---: | ---: | ---: |
| A build page: 1,024 keys whose rows are written again (the capture, then the commit phase that writes) | 130.5–132.4k buffers | 125.8–127.8k | about 4 buffers, one read |
| A busy commit phase: 1,024 orders' expiry changed in one transaction | 93.4–93.7k buffers | 82.4–83.3k | about 10.5 buffers, two reads |

- The build page costs about 3% more buffers and the busy commit phase about
  13% more. Each is a constant factor per row the refresh writes, so the bound
  per change holds. Times varied run to run on that machine by more than the
  difference (a page took 145–192 ms with the trigger and 128–161 ms without),
  so the buffers are the measure.
- A full build of the 20,000 rows took 3.0–4.5 s with the trigger and
  3.0–4.2 s without it.
- A row without a legacy order reads nothing: the trigger skips the lookup
  when `legacy_expires_ms` is NULL.

**The migration.** On a local copy at the layout before this change (its
columns, trigger and functions removed, its step unrecorded) with 75,800
token rows,
`schema migrate` took 227 ms in all: the step, the object pass (the trigger
function, the trigger and four reshape functions) and the views replaced. A
second run, with nothing to do, took 237 ms: the transaction's own checks are
most of it. The token table's ACCESS EXCLUSIVE lock is held from its `ALTER`
to that commit. Each `ADD COLUMN IF NOT EXISTS` waits at most 5 s for it
(`EXCLUSIVE_LOCK_TIMEOUT`) and takes none once its columns are there.

**The probe's plan.** The statements were rendered from this change and run
on the dev database, read-only. That table had 2,912 pages and 69,948 live
collection rows in 2,113 catalogue groups (78 Ethereum, 2,035 Polygon). It
has no legacy price or creation time until the deploy, so
`legacy_expires_ms::numeric` and `minted` stand in for them: the same
widths, rows and scan. Each was run twice in a row, warm, under
`EXPLAIN (ANALYZE, BUFFERS)`:

| Probe variant | Shared buffers | Emote, cheapest | Wearable, cheapest |
| --- | ---: | ---: | ---: |
| Refold and backfill checked per group, collections probed by key | 20,355 | 128.6–140.2 ms | 165.8–176.4 ms |
| One flagged-contract list per statement | 14,013 | 117.3–117.7 ms | 153.2–155.1 ms |
| The list, and Polygon's collections behind `OFFSET 0` (kept) | 8,620 | 110.1–114.3 ms | 145.6–145.9 ms |
| The list, with nested loops off for the statement | 8,620 | 99.6–100.1 ms | 136.8–139.6 ms |

- **Where the kept plan's buffers go:**
  - the table's sequential scan: 2,912;
  - the items side: 2,965 (`shop.items` 2,253, `shop.collections` 712);
  - the 78 Ethereum groups: about 2,030, nearly all of it their items looked
    up by URN (1,866);
  - the 2,035 Polygon groups: 717. One pass over `shop.collections` feeds a
    hash join. Probed by key, they read about 3 buffers a group.
- Nested loops off reads the same buffers and ran about 10 ms faster. But it
  is a setting for the whole statement, so it would also decide every other
  join there. The fence changes the Polygon join only.
- On a later, busier run the kept probe took 112.8–113.6 ms for emotes on
  sale, 132.1–141.3 ms for wearables on sale and 156.4–187.0 ms for
  recently listed, all at 8,620 buffers. The table's scan and aggregate had
  slowed to 88 ms from about 70 ms. The resolution was unchanged, at about
  23 ms.
- **The page after the probe** binds the window's 24 keys and their values:
  264 buffers, 9.7 ms the first time (11 reads), then about 1 ms.

**An item-ordered page** (wearables, newest), back to back on the same
database:

| Statement | First run | Then |
| --- | ---: | ---: |
| From the Account rows (`account_listing_token_item` and `_key`) | 128 ms, 3,211 buffers (33 read) | 23.5 ms, 3,202 buffers |
| From the book (`shop.legacy_order`) | 740 ms, 8,750 buffers (1,325 read) | 36.7 ms, 8,750 buffers |

**The source, checked both ways.** At this change's head, every live open
`shop.nft_order` row matched an open `shop.legacy_order` row on token, price,
seller, expiry and creation time, and the reverse: 1,226 Ethereum and 71,650
Polygon orders, no difference either way. No token had two live orders.
Every Account collection row whose legacy expiry was still ahead (183
Ethereum, 71,650 Polygon) had its seller's live open `shop.nft_order` row.

### After the reshape (2026-12-08)

This is the dev database once the build job had reshaped the rows written before the legacy price existed. The
shape is recorded (`rows_version` 1), no key is left to reshape, and all 72,868 legacy rows carry a price and a
creation time.

**The reshape.** 73 pages of up to 1,024 keys, measured with `pg_stat_statements` over the window that held it:
- the page statements took 123 ms each, 9.0 s in all;
- the window's 89 commit phases took 134.1 s. 73 of them are the reshape's, one per page, plus one for any commit
  retried after a serialization failure; the rest are the indexer's. Each page's commit phase recomputed its keys in
  1.5 s or more (134.1 s over 89 calls) if the indexer's took no longer on average than the reshape's, which was not
  measured (a busy indexer commit phase is not cheap: see the trigger table above). It took at most 1.8 s (134.1 s
  over 73), with the whole time the reshape's;
- about 2.0–2.4 minutes in all, estimated: from 9.0 s plus 73 × 1.5 s (under the same assumption), up to 9.0 s plus
  the whole 134.1 s. The catalogue read the legacy book until it ended.

**Sizes.** "Before" is 2026-12-07, after the Account rows existed and before the legacy price. "After" is 2026-12-08,
after the reshape and an autovacuum.

| Relation | Before (pages) | After (pages) |
| --- | ---: | ---: |
| `shop.account_listing_token` | 2,904 | 3,585 (28 MB) |
| `account_listing_token_page` | 2,610 | 3,547 |
| `account_listing_token_pkey` | 2,494 | 3,317 |
| `account_listing_token_total` | 2,358 | 3,389 |
| `account_listing_token_wide` | 4,391 | 6,308 |
| `account_listing_token_key` | not measured | 3,715 |
| `account_listing_token_item` | not measured | 326 |

The wider rows alone would give about 3,050–3,150 table pages. The rest is free space left by the updates that gave
the legacy rows their new columns. Most of them were not HOT, so each added a row version to the table and an entry to
every index:
- `pg_stat_user_tables` counts from the table's creation: its 78,429 inserts less its 2,630 deletes are exactly its
  75,799 live rows. In all it counts 227,313 updates and 6,961 HOT updates.
- On 2026-12-07 at 18:09Z, before the columns existed, the table had 75,819 live rows (`n_live_tup`). So at most
  2,610 rows were inserted after that. `n_live_tup` is an estimate that VACUUM and ANALYZE overwrite, so this bound,
  and the 70,258 and 90% below, are as exact as it was at 18:09Z. They also assume the statistics were never reset:
  the exact match above supports both, without proving them.
- All 72,868 legacy rows now have a legacy price. The columns were added without a default, so a row older than them
  got its price only from an update. At least 70,258 of them existed before the columns did, so each was updated at
  least once since. At most 6,961 of those updates were HOT: at least 63,297, 90%, were not.
- After the autovacuum, 127 rows were dead.
- Later writes reuse the free space, but the files keep their size.

**Rows on sale.** 73,672: the every-seller page statement's total with no signer bump, run by hand as a prepared
statement at 11:19Z and again at 14:19Z (see "Past 16 signers" above), the same both times.

**The reads, measured again.** `pg_stat_statements` times are server-side, with the pages in shared buffers. End-to-end
times are from a client outside the cluster.

The on-sale page of every seller (`first=24`) is the same statement on both days, read the same way: three calls of
the route, then `pg_stat_statements`. Before is 2026-12-07 at 18:09Z, after is 2026-12-08 at 10:22Z. The 124–134 ms
and 2,904 hits of [On-sale page of every seller](#on-sale-page-of-every-seller-2026-12-07) came from the statement
run by hand as a prepared statement, so they are not compared here.

| On-sale page of every seller | Before | After |
| --- | --- | --- |
| Statement | 94.1 ms (93.2–94.7), 2,907 hits, 0 reads, 808 temp blocks | 93.3 ms (91.7–94.6), 3,585 hits, 0 reads, 808 temp blocks |
| End to end, three calls | 0.65 / 0.54 / 0.57 s | 0.36 / 0.29 / 0.27 s |

The page still reads the table with its sequential scan: about one hit per table page. Its time did not change. The
end-to-end difference is outside the statement (the route and the network), not an effect of the reshape.

The catalogue's legacy-listing probe was measured differently on each side. Before is the 2026-12-07 probe above:
run by hand under `EXPLAIN (ANALYZE, BUFFERS)`, with stand-in columns, on a table of 2,912 pages; three of its shapes
come from its later, busier run. After is `pg_stat_statements` of the route's own calls: two calls per shape ran
the statement once (twice for recently listed).

| Probe shape (`first=24`) | Before | After |
| --- | ---: | ---: |
| Emotes, cheapest | 110.1–114.3 ms | 109.8 ms |
| Emotes on sale | 112.8–113.6 ms (busier run) | 107.3 ms |
| Wearables, cheapest | 145.6–145.9 ms | 143.6 ms |
| Wearables on sale | 132.1–141.3 ms (busier run) | 128.8 ms |
| Recently listed | 156.4–187.0 ms (busier run) | 133.9–136.1 ms |
| Default order | not measured | 144.6 ms |
| Shared buffers | 8,620 | 9,311–9,313, 0 reads, no temp |

End to end, the six shapes took 0.31–0.57 s on the first call and 0.15–0.44 s on the repeat. The methods differ, so
only the buffers compare, if `EXPLAIN (ANALYZE, BUFFERS)` and `pg_stat_statements` count this statement's shared
buffers the same way (the stand-in columns aside): 691–693 more, about the table's 673 new pages.

**Fallbacks.** The serving process scraped was up from 08:30Z to 10:23Z on 2026-12-08, about 7 hours after the
reshape ended. It answered 13 catalogue and 29 `/v1/nfts` requests, and `catalyst_account_listing_exact_reads_total`
had no series at all. The counter appears on its first increment, so in that window no read of any reason, `signers`
included, fell back to the exact reader. The processes that served from 01:31Z to 08:30Z took their counters with
them, so earlier counts are not available.

### LAND "all" page (2026-12-04)

The LAND page's default "all" read: `/v1/nfts?isLand=true&minEstateSize=1&sortBy=newest&first=24`.

**Before, on the dev database.** The statements are the route builder's, read-only, with the pages mostly cached.

| Statement | Buffers | Time |
| --- | ---: | ---: |
| page | 2,411,664 | 3.4 s |
| total | 522,722 | 0.8 s |

From outside, the request answered 503 at the 10 s bound when cold, and 4–6 s warm. The page probed seven relations for each of the 95,790 owned LAND tokens:

| Probe | Buffers |
| --- | ---: |
| first transfer | 479k |
| touched event | 383k |
| `estate_land` | 353k |
| `land_data` ×2 | 557k |
| open order | 299k |
| last sale | 297k |

**After: the LAND rank.** These figures are from `the_ranked_land_page_reads_its_own_keys`, on 20,000 parcels and 400 estates (half with a member), the pages cached. The ranked read's cost follows the page, not the number of tokens.

| Read | Buffers |
| --- | ---: |
| the first page of 24 | 448 |
| a page at 1,000 | 469 |
| the total | 3 |

**LAND sorted by name.** On a PostgreSQL 17 fixture with 90,000 owned parcels, 6,500 owned estates, 3,250 memberships and 96,500 transfer events, the legacy and indexed queries returned the same 24 complete rows in order. Buffers below are shared hits plus reads.

| Statement | Buffers | Execution |
| --- | ---: | ---: |
| Legacy All page | 1,167,969 | 28,140 ms |
| Indexed All page in the same snapshot | 784 | 1.74 ms |
| Indexed All page, first SELECT on a file-copy clone | 784 (30 reads) | 3.13 ms |
| Legacy capped total | 400,368 | 153 ms |

The file-copy clone starts with cold PostgreSQL shared buffers. Its host filesystem can cache the blocks. These SQL timings exclude HTTP, serialization and the separate query for member coordinates.

On the dev database, the page touched 2,393,738 buffers and its total 504,737. Sorting only the candidate keys still touched 5,797 buffers. The published rank count took 9 buffers. Fetching coordinates for the 1,466 members of the selected estates took a further 178. The ordered page uses at most `first + skip` candidates per registry and name-length stream before fetching details for `first` keys.

**Writer side.** On 90,000 owned parcels and 6,500 owned estates, with names on every eighth token, each source statement was run with and without the rank triggers (`EXPLAIN ANALYZE`, rolled back):

| Statement | Rows | Without | With |
| --- | ---: | ---: | ---: |
| Withdrawal (owner to NULL) | 1 | 0.4 ms | 0.7 ms |
| Withdrawal | 1,000 | 6.0 ms | 41.5 ms |
| Withdrawal | 90,000 | 791 ms | 3,249 ms |
| Transfer between owners | 90,000 | 1,213 ms | 1,256 ms |
| Mint | 1,000 | 5.3 ms | 36.4 ms |
| Mint | 90,000 | 628 ms | 3,128 ms |
| Estate sizes | 6,500 | 60 ms | 262 ms |
| Metadata upsert (renames) | 1,000 | 5.6 ms | 30.6 ms |
| Metadata upsert (renames) | 90,000 | 1,005 ms | 3,379 ms |

A row that changes eligibility or name costs about 30 µs more, whatever the table size. A transfer between owners costs about 1 µs. With 90,000 oversize names in one registry, one more oversize name took 2 to 11 ms to place, 256 in one statement 164 ms, and 1,000 in one statement 682 ms. A respace in the current order took 143 ms. Ranking every oversize name of that registry once instead took 3.6 s, so a statement does that only when it writes more than a quarter of the registry's oversize names.

The advisory lock is held from a writer's first source statement to its commit. While a transaction withdrew all 96,500 rights (3.61 s), a metadata write started meanwhile waited for it to commit, and a concurrent read of the 24 indexed keys took 18 ms. On the dev database, LAND had 240 events in about seven days, so a fold usually holds the lock for milliseconds.

**Fold side.** These are the statements a rank-maintaining fold runs, measured as SELECTs on the dev database (92,598 parcels, 6,535 estates, 65,117 memberships).

| Statement | Buffers | Time | When it runs |
| --- | ---: | ---: | --- |
| owned-parcels count | 2,554 | 118 ms | changed folds and re-initialisations |
| estate sizes | 960 | 60 ms | changed folds and re-initialisations |
| every right's first transfer | 16,934 | 1.6 s | the migration step and a re-initialisation |

As the fold runs them, `the_rank_maintenance_of_a_changed_fold_is_bounded` measures the estate sizes at 36 buffers and the rank upsert with both counts at 453. That's on 20,000 parcels, one owner each, and 400 estates. A fold with nothing to fold writes only the rank row's height. On the dev database, 240 LAND events fell in 48 blocks over about seven days, so changed folds cost on the order of 48 × 3.5k ≈ 170k buffers a week.

### LAND on-sale page and prices (2026-12-05)

The LAND page's on-sale read, `/v1/nfts?isLand=true&isOnSale=true&minEstateSize=1&sortBy=recently_listed&first=24`, and `/v1/prices?category=land`.

**Before, on the dev database.** The route builder's statements, run twice as read-only prepared statements; the second run is shown. Legs off is what the dev database serves (`TRADE_LISTING_LEGS_READS` unset).

| Statement | Legs off | Legs on |
| --- | ---: | ---: |
| page and total | 96,072 | 27,512 |
| page and total, best direct rewrite | 57,906 | 9,018 |
| `/v1/prices?category=land` | 73,654 | |

The direct rewrite computes each listed token's sort keys once, then counts and pages from that set. It returns the same 24 rows and total (221). It still verifies every unexpired LAND listing (781 of the 5,506 in history): their verdicts alone cost 3.1k buffers. `idx_trades_type_expires` ranges over all 19,615 unexpired NFT orders to find LAND's.

**After: the LAND on-sale offers** (DATABASE.md, "The LAND on-sale offers"). Measured by `the_offers_read_a_bounded_number_of_buffers` on 1,000 offers (500 by trade, 500 by legacy order) over 1,000 parcels, the pages cached:

| Read | Buffers |
| --- | ---: |
| the gate | 14 |
| the gate, right after consuming 1,000 trades' journal entries | 64 |
| the first page of 24 and its total | 403 |
| a page at 500 | 400 |
| the price histogram | 64 |
| today's page and total on the same fixture (legs on) | 3,085,978 |
| the refresh's staging statement (the index job, not a request) | 23,131 |

**Refresh workload.** Last week on the dev database:
- 146 Ethereum trades were created, 41 of them selling LAND or Estates;
- 19 Ethereum trade events;
- LAND authorization events in 43 blocks;
- no cancellations and no LAND legacy order events.

That is on the order of 130 refreshes a week. It is an estimate: asset edits, verdict retries and takeovers aren't counted. The refresh job runs every second; a pass with nothing owed reads the journal and the state, and records itself on the state row. A refresh that changes no offer writes only the state row; one that does rewrites only the offers that changed, at a new generation.

### LAND on-sale geography filters (2026-12-06)

The LAND page's on-sale read with its road and near-plaza filters: the same URL plus `adjacentToRoad=true`, or `minDistanceToPlaza=1&maxDistanceToPlaza=10`.

**Before, on the dev database.** The route builder's statements as the dev database runs them (listing legs reads off), with their parameters inlined, run twice in one read-only transaction:

| Statement | Buffers | First run | Repeat |
| --- | ---: | ---: | ---: |
| road page and total (24) | 523,755 (17,529 read) | 6.2 s | 1.9 s |
| near-plaza page and total (20) | 844,880 (3,959 read) | 3.3 s | 1.8 s |

From outside, uncached: 6.94 s first and 1.79 s on repeat for road, 3.17 s and 1.74 s for near-plaza.

**After: the geography stored with each offer.** Measured by `the_offers_read_a_bounded_number_of_buffers` on 1,003 offers over 1,000 parcels and an estate of 399 parcels:

| Read | Buffers |
| --- | ---: |
| road page and total | 191 |
| road price histogram | 66 |
| near-plaza page and total | 206 |
| near-plaza price histogram | 66 |
| today's road page on the same fixture | 42,199 |
| today's near-plaza page on the same fixture | 52,349 |
| the page with no geography filter | 430 |
| the refresh's staging statement (the index job, not a request) | 30,726 |

The page's plan reads no `shop.land_proximity` cell. In the staging statement, each subplan that reads an estate's cells runs once for the estate, however many offers it has.

### LAND on-sale newest (2026-12-06)

The LAND page's on-sale read sorted by newest: `/v1/nfts?first=24&skip=0&sortBy=newest&isLand=true&isOnSale=true&minEstateSize=1`.

**Before, on the dev database (c08a4708e).** The page guard measured 2,577 ms first and 422 ms on repeat. The route builder's statement as the dev database runs it (listing legs reads off), with its parameters inlined, read 96,162 buffers in 285 ms and 96,149 on repeat. That was with every page cached; on a cold cache those buffers are reads. It verified every open LAND listing: 5,520 probes each of `trades_pkey` and `trade_assets_erc20`.

**After: the mint time stored with each offer**, measured by `the_offers_read_a_bounded_number_of_buffers` (1,003 offers over 1,000 parcels). The newest page and total read 404 buffers, like the cheapest page's 429.

### Bid fold idle pass (2026-12-06)

The sales index's bid fold (`sales_index::FOLD_BIDS_SQL`), on every pass of both networks. Replays on the dev database are read-only SELECTs of the statement at the live parameters, with every queue empty and the fold mark at the nft cursor. They run without parallel workers, as the fold does: it writes, so PostgreSQL never plans it in parallel.

**Before.** By pg_stat_statements, 622.8 to 629.6 buffers per pass, about 3.9 passes a minute. Replay:

| Plan | Ethereum | Polygon |
| --- | ---: | ---: |
| custom | 1,212 buffers, 7.0 ms (1,189 in one bitmap scan of `sale_event_bidder_idx` on the network, 43,789 entries) | 18 |
| generic | 1,206 buffers, 4.9 ms (the same scan) | 3,747 buffers, 1,310 ms (111,799 entries) |

**After: each touched key's creation by one probe.** Replay of the new statement:

| Plan | Ethereum | Polygon |
| --- | ---: | ---: |
| custom | 15 buffers, 0.7 ms | 16 to 22, 0.5 ms |
| generic | 15, 0.4 ms | 16, 0.4 ms |

`an_idle_bid_fold_reads_a_bounded_number_of_buffers` (3,000 bids folded once) reads 14 buffers on an idle pass under the custom plan. Under the custom plan, a generic one, and the custom plan without nested loops, an idle pass reads no creation and a pass that touches five keys probes each key once. A read-only comparison of the old and new `created` over every bid key gave identical multisets (Ethereum 24,875 keys, Polygon 66,445). A full fold reads 2.3 to 3.3 times the buffers in no more time (Ethereum 366 ms against 396, Polygon 1,407 ms against 1,817).

### Trades mirror status counts (2026-12-07)

`GET /v1/trades-mirror`, which the Shop's discovery pages call on every page.

**Before, on the dev database.** By pg_stat_statements, its count of `shop.trades` by provenance read 7,662 buffers (408 reads) for its one row, 129 ms, about 0.72 calls a minute. The page guard measured 1,683 ms first on 9fd4b1d85, and 1.97 s cold on 2026-12-07.

**After: the sums of `shop.trades_count_deltas`.** The read is a seq scan, and its buffers are the table's pages; `the_mirror_counts_read_the_table_pages` asserts that the two are equal. Local PostgreSQL 17:

| Table | Rows | Pages, and the read's buffers |
| --- | ---: | ---: |
| 5,000 single-trade statements, before a fold | 5,001 | 32 |
| after the fold: one live row, the deleted ones still on their pages | 1 | 32 |
| after a VACUUM: the folded row on the last page keeps the table from shrinking | 1 | 32 |
| 1,000 unfolded statements, on the database of the write runs below, after them | 1,003 | 8 |

**Write cost.** Measured on local PostgreSQL 17 with 75,002 trades:
- in warm sessions, as pooled connections run;
- medians of 20 runs in rolled-back transactions;
- in blocks alternating the counting triggers on and off.

The triggers' buffers are their nested statements', as auto_explain logs them. Each statement's own plan read the same buffers with the triggers on or off.

| Statement | Counting triggers | Their buffers | Statement, triggers on / off |
| --- | ---: | ---: | ---: |
| `insert_trade`'s insert (the mirror) | 0.037 ms | 3 | 0.195 / 0.141 ms |
| listing creation's insert (`POST /v1/trades`) | 0.032 ms | 3 | 0.186 / 0.179 ms |
| the TS import's trades upsert, 5,000 staged: 2,500 new, 2,500 mirrored copies turned local | 0.72 ms | 8 | 106.8 / 108.0 ms |

**The rate of counting statements on dcl.dev.**
- `/v1/trades`, newest first, held 945 trades created in the seven days to 2026-12-07T05:00Z, 72 of them in the last day. The mirror inserts each upstream trade in a statement of its own, so that is about 135 counting statements a day.
- The node has 2 local trades.
- With a fold every 60 s, the table holds the folded row and, most of the time, no delta. A day under a held xmin horizon adds about one page.
- `catalyst_shop_trades_count_folded_deltas_total` measures the rate once deployed: the rows each fold deletes, but the one that held the counts.

### Idle passes of the index drain jobs (2026-12-12)

The trade listing legs drain (one pass per network) and the LAND and item offer refreshes run every second, and each pass that found nothing to do rewrote its state row (`drained_at` / `refreshed_at`) in a transaction of its own. The sale-categories job, every 2 seconds per network, inserted the empty-contract cursor row and locked it `FOR UPDATE` in two transactions on every pass. Now an idle drain or refresh records itself only once its record is `HEARTBEAT_EVERY` (60 s) old, which keeps the stand-down rule's 600 s window, and an idle sale-categories pass opens no transaction (DATABASE.md, "Shop open-trade listing legs", "Historical marketplace sale inputs", and the LAND and item offers sections).

**Before,** on the proof-of-concept deployment, from two statistics snapshots 3,613 s apart (02:27:50 to 03:28:04 UTC, 2026-12-12), scaled to one hour. The database runs with `synchronous_commit = on`, so each transaction that takes an xid flushes WAL at commit.

| Counter | Over the 3,613 s | Per hour |
| --- | ---: | ---: |
| `shop.trade_listing_state` updates (`n_tup_upd`, two network rows) | 7,122 | 7,096 |
| `shop.land_listing_state` updates | 3,584 | 3,571 |
| `shop.item_offer_state` updates | 3,582 | 3,569 |
| transaction ids (`next_xid`), whole database | 68,699 | 68,444 |
| commits (`xact_commit`), whole database | 416,564 | 415,015 |
| WAL (`pg_stat_wal.wal_bytes`), whole database | 103.7 MB | 103.3 MB |

The three state tables took about one update a second per row, 14,236 an hour, each in a transaction of its own. The last three rows count everything the database ran, not these jobs alone. The sale-categories passes show in no update counter: they took row locks, not updates.

**After,** local, synthetic: PostgreSQL 18 otherwise idle, with `synchronous_commit = on`. Each job ran alone at its production cadence for 300 s of real time, every pass idle. xids from `pg_current_snapshot()`, WAL from `pg_current_wal_insert_lsn()`:

| Job | xids per 5 min, before / after | WAL bytes per 5 min, before / after |
| --- | ---: | ---: |
| trade listing legs (2 networks) | 599 / 10 | 129,128 / 4,240 |
| LAND offer refresh | 303 / 5 | 68,608 / 4,008 |
| item offer refresh | 303 / 5 | 72,280 / 3,968 |
| sale categories (2 networks) | 596 / 0 | 61,096 / 2,600 |

A 300 s window with no pass wrote 2,576 bytes, so an idle sale-categories pass writes nothing. What remains is one heartbeat per state row a minute. The heartbeat updates were HOT on both sides, and `xact_commit` barely moved: idle passes still commit, read-only.

The item refresh and the reader gate share the SHA-256 of the full decision SQL after the process installs its served chains. Earlier calls compute the digest each time so the default mainnet pair cannot persist into a testnet run. In separate unoptimized local Rust test processes, constructing and hashing 36,227 bytes of mainnet SQL took 42.34 µs per call, and borrowing its cached digest took 9 ns. For Sepolia and Amoy (36,290 bytes) the times were 41.61 µs and 10 ns. These are medians of nine rounds with 50 fresh computations and 100,000 warm lookups per round. Both digests matched fresh computation. This isolates the fingerprint cost and excludes database and end-to-end latency.

**To measure after the deploy:** the same two snapshots an hour apart. `n_tup_upd` of each state table should fall to about 60 an hour per row (`shop.trade_listing_state` about 120, for its two rows) while the jobs are idle, and `next_xid` should fall by the heartbeats removed plus the sale-categories passes' xids.

## Factory list hint revalidation

On 2026-12-05, the collections walk held 6,250 verified hints and had zero
pending. Read-only plans measured 6,661 shared buffer accesses for the
legacy proof and 6,655 for the recorded-height join. An exact pending-hint
guard reduced each to 327. The release-shaped recorded `EXISTS` read went
from 6,664 to 327. With one high-ordinal hint made pending in the query,
the guarded positive proof still ranked the creations and used 6,335
buffers against the single-hint budget of 20.

On a PostgreSQL 17.6 fixture with 6,250 hints, 6,250 creations in two
factories and 301 cursors, the four release updates together used 802
buffers on an empty pass. The guard and partial index reduced this to 8
with a generic plan and 6 with a custom plan. None of the three window
nodes ran. The full hint rows and pending counts matched the previous
updates for empty, legacy, recorded, wrong-address and future-height cases
in both plan modes.

On 2026-12-06 the same-sized PostgreSQL 17.6 fixture compared the released
pending guard with the maintained factory slots. Counts below include the
writes from all proof updates. A full table hash and the number of pending
hints agreed in all 15 cases under both generic and custom plans.

| Work per pass | Released guard, generic | Maintained slots, generic |
| --- | ---: | ---: |
| Empty | 8 | 4 |
| One newly written recorded hint | 168 | 19 |
| One newly written legacy hint | 164 | 19 |
| One displaced ordinal | 304 | 17 |
| Eight newly written recorded hints | 240 | 76 |
| Eight displaced ordinals | 374 | 61 |
| 32 scattered pending hints across two factories | 572 | 391 |
| 6,250 hints beyond the full-history cursor | 57,105 | 4 |
| All 6,250 eligible | 75,595 | 62,597 |

Across two factories, two and eight scattered hints used 32 and 98
buffers. After a server restart, one newly written match or displacement
used 18 or 16. When the hint was already pending at restart the first
update used 27 or 25, exceeding the single-hint budget of 20. The persisted match took
1.55 ms and the displacement 0.49 ms with the OS cache retained. Eight persisted hints used 84 or
69 against 104. A full backlog took 196–226 ms with the slots and 101–124 ms
with the guard.

With 6,250 pending heights, the RPC fallback read the five heights beyond
the cursor in 3 buffers, fetched the two sampled hashes in 3 and demoted
one orphan in 9 under either plan mode. All three predicates use the
network and proof height as index conditions.

The source triggers made a single append cost 39 buffers (previously 7),
eight batched appends 112 (previously 56) and one historical insertion
displacing the tail 82 (previously 7). A batch of 1,000 ordinary events
used 3,045 in both versions.

## Ethereum collections-v1 first walk

On 2026-11-26 the Ethereum `collections` walk (`shop::market::collections_v1`) ran its first history over `rpc.decentraland.org/mainnet`, which takes at most 10,000 blocks per `eth_getLogs`, with the default settings (10,000-block windows, a budget of 100 `eth_getLogs` per pass) and an empty scratch database. It walked from block 8,828,687 to the head, 17,671,095 blocks, in 18 passes run back to back, with 7,108 HTTP requests in all: `eth_getLogs` plus the headers of each window's bracket and of the blocks holding logs. That run recorded only the total. A two-pass rerun over the same start counted the requests by kind. Each pass spent its 100-request budget on `eth_getLogs`, about one per 10,000-block window: 989,704 and 1,000,000 blocks. Each pass also sent about 300 other requests, for the chain, the head, each window's bracket and the blocks holding logs: 299 and 302. So the full walk's `eth_getLogs` came to about 1,770, one per window, and the rest were headers. It took 2,198 s, plus the pause between passes a job adds (`MARKETPLACE_INDEX_INTERVAL_SECS`, 5 s, or 30 s under the mirror posture). It kept 438 `add_item`, 73,506 `issue` and 52 `ownership_transferred` rows. The 438 items and the 73,506 mints equal the collections subgraph's v1 items and their total supply at block 26,499,473. After the catch-up, each pass reads the same 42-address filter over the new blocks only. The command is in the `measure_the_first_walk` test, which prints each pass's `eth_getLogs` and other requests (`COLLECTIONS_V1_MEASURE_PASSES` stops it early).

## Mainnet first catalogue projection

On 2026-11-27, a release build timed
`chain_walk::mark_folded` through commit, including the production
`ChainIndex::publish` hook and catalogue writes. PostgreSQL 17.6 ran on an
Apple M5 Pro with 48 GiB RAM, `fsync=on`, 128 MiB shared buffers, 4 MiB
`work_mem` and the application's 60-second statement timeout.
The measured source was `88f590015d899d3401f6951a4d6bdd27cdd4c027`.
The cutover landed in [#2603](https://github.com/decentraland/dcl-one/pull/2603)
as squash commit `0e2775bce098799db4a596a24845da51f191b417`.

The synthetic event log used the public collections subgraphs' fixed-block
catalogue captures on Polygon at 98,002,177 and Ethereum at 26,499,473. It
preserved contract and item counts, the mint-count distribution per item,
metadata, and current roles. Event positions and historical changes were
generated. Polygon had 6,196 collections, 11,986 items, 5,281,272 `issue` rows
and 62,188 other events, including grants for all 182 observed item minter
pairs. Ethereum had 42 collections, 438 `add_item` rows, 73,506 `issue` rows
and 52 `ownership_transferred` rows. The shared event table and indexes occupied about
1.5 GiB. Each successful publication produced the expected row counts and
total supplies with zero pending collections.

| Network and starting copy | Publish wall time | Same cursor row probe waited | Shared catalogue lock probe waited |
| --- | ---: | ---: | ---: |
| Polygon, empty output tables for this network | 1.262 s | 1.259 s | 1.259 s |
| Polygon, replace a mirror-sized copy, three runs | 1.270–1.314 s | 1.267–1.311 s | 1.267–1.310 s |
| Ethereum, empty output tables for this network | 50.6 ms | 41.2 ms | 41.1 ms |
| Ethereum, replace a mirror-sized copy, three runs | 22.4–25.0 ms | 18.4–21.2 ms | 18.3–21.1 ms |
| Polygon, larger edit and minter history, three runs | 2.180–3.261 s | 2.175–3.257 s | 2.175–3.257 s |

The heavier Polygon fixture kept the same 5,281,272 `issue` rows and the
same output counts. It added 20 metadata edits per item and grants and
revocations for 500 former finite item minters, bringing the number of
events other than `issue` to 302,908. The finite-minter replay joined
451,844 additional rows from the existing mint history. In the ordinary
Polygon replacement runs, the observed
`RowExclusiveLock` holds on `shop.collections` and `shop.items` were
0.39–0.57 s and 0.40–0.57 s. For Ethereum they were 7–8 ms and 8–11 ms.
`pg_locks` was sampled every 2 ms plus query time. Competing same-row and
shared advisory lock probes started after the exclusive catalogue lock was
observed. The writer already held the collection cursor row then.

An independent `/v1/collections` request and the NFT and sales address
readiness query finished while the publishing transaction was open. A
proven mirror copy served 200 and admitted the walks. The cold copy served
`503 collections-index` and the walks waited for a collections source.
Both checks passed after publication. Terminating the heavier Polygon run
after it had deleted old item rows rolled the transaction back. The old
mirror copy and published cursor stayed visible, the committed log and
`fold_through` survived, and a new owner projected again in 2.167 s. A
fresh Ethereum publisher on an already-owned copy rebuilt it in 21.9 ms.

These timings cover local publication with a committed log and resolved
creation reads. Deployment contention, provider catch-up and the job's
pass and retry intervals can extend the cutover. The historical RPC
walk is measured separately in [Ethereum collections-v1 first walk](#ethereum-collections-v1-first-walk).

## Collections creation read before the publication (2026-12-05)

**Fault:** a pass that walked a new Polygon collection published its fold with
the collection still waiting for its creation read (`pending = 1`). Every
catalogue read covering Polygon, priced or not, then answered 503 until the gate before
the next attempt read it and a later pass published again, about 20 to 30
seconds. On the development deployment that happened about 11 times a day,
and five of the eleven failures the feed warmer recorded in a day fell within
seconds of a collection's creation.

**Fix:** the pass takes the creation reads of the collections walked since
the standing publication before it publishes, and a projection that would
still count a waiting collection rolls its publishing transaction back. The
standing publication keeps serving. The pass waits 10 seconds at most for
the read.

**Method:** `EXPLAIN (ANALYZE, BUFFERS)` on the development deployment's
database, read-only, with 6,250 walked Polygon collections, all read. The
prepared statements ran with `plan_cache_mode` forced to the generic plan and
to the custom one. The RPC time is 20 runs of the read the pass sends for one
collection: five `eth_call`s in one JSON-RPC batch, pinned to the finalized
block's hash. They ran from a workstation to the public Decentraland Polygon
relay, one second apart.

| What the pass reads | Plan | Buffers | ms |
| --- | --- | ---: | ---: |
| The gate's read of every walked collection without a read (before each attempt, unchanged) | custom | 6,548 | 12.3 to 28.5 |
| The pass's range, 150 blocks walked since the publication, no creation | generic | 4 | 0.12 |
| The pass's range, 3,600 blocks | generic | 8 | 0.15 |
| The pass's range holding one creation, with its read | generic | 7 | 0.16 |
| The same range without the CTE (planner takes `collection_event_replay_idx`) | generic | 1,469 | 10.1 |

The five calls took 419 ms at the median (p95 749 ms, minimum 89 ms,
maximum 788 ms), all answered; the figures time the batch alone, not the
seed write. So a pass with no creation adds the bounded range alone. A pass
that walks one publishes the collection about half a second later than its
fold would have published. In between, priced reads are served the standing
publication within its 30-minute window, and descriptive reads whatever its
age. An authorizing read still refuses while catalogue events are walked
past the publication, as before.

## Collections publication writes only the changed rows (2026-12-12)

A publication that resumes a collection from the stored rows (`collections_projection::advance`, the Polygon incremental path) upserts only the collection and item rows its events change. Before, it upserted the collection row and every item of each collection an event touched, so one mint in a collection of K items rewrote K + 1 rows under the exclusive catalogue lock and the `collections` cursor row. Rebuilds and collections folded again from their creation still write every row (DATABASE.md, "Builder chain state workload" and "The item offers: what the grouped item reads will read").

**Before,** on the proof-of-concept deployment, 2026-12-12 (cumulative `pg_stat_statements` counters, and the Polygon mints of the preceding ~43,200 blocks, about a day):

- The index's item upsert wrote 74,889 rows in 1,772 calls, 42.3 rows a call; its collection upsert wrote 7,473 rows in the same number of calls, 4.2 a call. The item upsert is the one statement of every catalogue write of the index (a rebuild, the Ethereum fold and a resume alike), so the counter does not separate resumes from whole writes.
- 650 mints landed in 60 collections a day. The minted collections held 2 items at the median, 9 at p90 and 17 at most; weighted by mints, 5.6 items. So a resumed publication rewrote up to 5.6 item rows and the collection row for each mint: up to 650 × 5.6, about 3,600 item rows a day, where it now writes the minted item alone.

**After,** local, synthetic: one publication through the walk's path (cursor update, catalogue lock, projection, commit) over 6,200 collections of 2 items plus the minted ones, on PostgreSQL 18, debug build. Rows from `pg_stat_xact_user_tables` inside the publishing transaction, WAL from `pg_current_wal_insert_lsn()` around it, time as the median of 7 runs:

The synthetic comparison used regenerated keys. It excludes the cost of comparing stored URNs and derived columns directly and of replaying a collection with unrepresentable values. Treat the timings as estimates for clean data.

| One publication | Item rows written before / after | WAL before / after | Time before / after |
| --- | ---: | ---: | ---: |
| one mint, 1 item | 1 / 1 | 1.4 KB / 1.2 KB | 9.5 / 8.2 ms |
| one mint, 10 items | 10 / 1 | 5.9 KB / 1.2 KB | 9.0 / 7.8 ms |
| one mint, 100 items | 100 / 1 | 160 KB / 1.3 KB | 18.4 / 12.1 ms |
| one mint, 1,000 items | 1,000 / 1 | 1.7 MB / 1.2 KB | 74.3 / 19.9 ms |
| 50 mints in 50 collections of 100 | 5,000 / 50 | 8.5 MB / 86 KB | 367 / 66 ms |

A mint no longer rewrites the collection row. Before, 84 % of the rewritten item rows at 100 items, and 98 % at 1,000, were not HOT updates, so each added an entry to every `shop.items` index. The item offer journal gets one row per mint either way: the trigger's `WHEN` already dropped the unchanged rows. The catalogue lock and the cursor row are held for the whole publication, so their hold time is the time column. The time after still grows with the collection's size, because the fold reads and resumes every item of a touched collection; only the write is cut. At the deployment's 5.6 items per mint the gain is the 1-to-10-item rows of the table, about 1 ms and a few KB per mint; it grows with the size of the collections minted. An approval change or a creatorship transfer still rewrites every item it changes.

**To measure after the deploy:** the item upsert's rows per call in `pg_stat_statements`, taken as a difference over a day and set against the day's mints; on resumes it approaches the number of item rows the events change.

### Incremental collection discovery and bounded JSON batches (2026-12-12)

**Before**

The full check for walked collections missing from the catalogue read about 6,250 buffers at 6,200 collections and 5.6 million logged events. It took 4.5 to 5.5 ms warm and 72 to 152 ms with cold shared buffers.

**After**

The Polygon walk checks all creations every 64 committed generations. It rolls back a waiting publication and retries the same window. A direct projection that persists a positive pending count also triggers the full check. A touched collection without a usable row is always replayed.

The table compares scanning every publication and copying each JSON chunk with incremental discovery and serializing only the current chunk. Local PostgreSQL 18.7, warm database, debug test builds. The fixture used the Polygon collection log, a proven seed, and 6,200 additional matched creation and collection rows. The single mint changed the supply of item 0 in the two-item fixture. The large write used 2,500 distinct items copied from that collection. Each trial rolled back to the same input. Projection timings cover `project_in` in an open transaction, including the catalogue lock and the marker update. The write timing covers `write` alone. All exclude commit.

| Median across three runs per build | Before | After |
| --- | ---: | ---: |
| Quiet projection | 2.436 ms | 0.621 ms |
| One mint | 2.760 ms | 1.229 ms |
| Full 2,500-item write | 184.3 ms | 192.1 ms |
| Peak test process RSS | 55.0 MiB | 43.6 MiB |

Each run used 21 timed quiet and mint trials after three warmups and seven large writes after three warmups. The times are medians of those run medians. Runs alternated in pairs on a dedicated cluster, with other builds on the host. Peak RSS from macOS `/usr/bin/time -l` covers the entire test process. The full write traded lower memory for a slightly higher observed median, with overlapping run ranges (165–212 and 188–197 ms). Under concurrent database tests the full-write medians were 225 and 250 ms and peak RSS was 55.0 and 44.8 MiB. No write latency improvement is claimed. The quiet and mint measurements cover ordinary generations between audits.

**To measure after the deploy**

Include reconciliation passes when comparing production p95 and p99 publication times, and check the anti-join call count against committed generations in `pg_stat_statements`.

## Sales coverage of collections without an NFT watch (2026-12-06)

**Before:** every check of a network's sales publication (each read that
shows a latest sale, the Account NFT page and the creators directory among
them) asked whether a collection created by the NFT walk's time had no
watch. It probed `shop.nft_contract` once per collection of the network.

**After:** it reads the network's earliest creation time in
`shop.nft_watch_missing`, a set that statement triggers on both tables keep
equal to that anti-join, and compares it with the walk's time.

**Method:** `EXPLAIN (ANALYZE, BUFFERS)` of the prepared statements, warm.
Before: on the development deployment's database, read-only, with 6,251
Polygon and 42 Ethereum collections, all watched. After: on a local
PostgreSQL 17.6 copy of those collection keys, watches and NFT cursor times,
with the schema of this tree. The cursor lookup, read on the development
database by its primary key, took 2 buffers on each network.

| Statement | Plan | Polygon buffers | Polygon ms | Ethereum buffers |
| --- | --- | ---: | ---: | ---: |
| Before: the anti-join | custom | 15,474 | 31.9 to 34.5 | 11 |
| After: the set empty, as on the development data | custom | 1 | 0.005 | 1 |
| After: one unwatched collection before the walk's time | custom | 2 | 0.009 | |
| After: 6,000 unwatched collections past the walk's time | custom | 4 | 0.037 | |
| After: the same | generic | 4 | 0.011 | 3 |

An `EXISTS` over the set with the walk's time joined in read all 6,000 rows
(70 buffers) under both plans, since the planner expected an early match. The
minimum reads the index's first entry whatever the set holds.

Writers pay the triggers. On the copy, per statement: a 100-collection
update that changes no key 0.18 ms (it returns before taking the fence), a
collection insert 0.07 ms, a watch insert 0.15 ms, a watch progress update
0.07 ms and a watch delete 0.06 ms. The object pass's seed of the set read
330 buffers in 1.4 ms.

## Sales admission: late collections and Polygon store coverage (2026-12-06)

**Before:** every read that admits a published sale ran two statements whose
work grows with data:
- One joined every late collection (a watch with a backfill) with every
  covered one. Nothing indexes `backfill_from_block IS NOT NULL`, so it read
  all of the network's watches.
- On Polygon, one tested every unchecked store line through the cutoff
  against the catalogue and the factory log: two index probes per line.

**After:** both read state the writers' triggers keep exact
(`shop.sale_backfill_state`, `shop.sale_backfill_change`,
`shop.store_sale_issue_owed`), plus the two ends of `store_sale_unmatched`
above the factory proof.

**Method:** `EXPLAIN (ANALYZE, BUFFERS)` of the prepared statements, warm.
- **Before, on the development deployment's database**, read-only. The
  backfill comparison's Query Identifier equals the live statement's.
  `pg_stat_statements` gave it 62.5 buffers per call over 109,728 calls, and
  the store coverage 1.0 over 57,411; the development data has no unchecked
  line.
- **After, and the store backlogs, on a local PostgreSQL 17.6 database**
  built from this tree's schema. It holds the development deployment's
  watches (6,293, of them 234 late on Polygon, all covered), catalogue rows
  (6,293) and factory creations (6,251), plus 600,000 store lines with their
  Issue. The backlogs add unchecked lines of unlisted issuers.

| Statement | Plan | Before | After |
| --- | --- | ---: | ---: |
| Late collections, Ethereum | custom | 29 (development); 29 (copy) | 3 |
| Late collections, Polygon | custom | 96 (development); 88 (copy) | 3 |
| Late collections, either network | generic | | 3 |
| The pass's backfill tuple, no change, either network | custom, generic | the same statement as before | 3 |
| Store coverage, no unchecked line | custom | 1 (development); 1 (copy) | 6 |
| Store coverage, 10,000 unchecked lines | custom | 40,326 | 8 |
| Store coverage, the same plus one owed line | custom, generic | 40,330 | 11 |
| Store coverage, 100,001 unchecked lines | custom | 403,422 (270 ms) | 11 (under 3 ms) |

A read of both networks goes from 126 buffers to 12 on the development data,
and at most 17 with any store backlog.

**Writers.** On the copy, warm, each statement's new trigger took:

| Statement | Trigger time |
| --- | ---: |
| 100-row catalogue update of names only (returns early) | 0.12 ms |
| 1,000 non-creation collection events (returns early) | 0.05 ms |
| 1,000 store lines with their Issue (returns early) | 0.08 ms |
| A backfill's progress update (returns early) | 0.03 ms |
| One watch with a backfill | 0.63 ms |
| One covered row | 0.36 ms |

**At a skew:** one issuer with 100,000 unchecked lines, beside 100,001
unchecked lines of other issuers:

| Statement | Trigger time |
| --- | ---: |
| List it with a catalogue row before every line | 1.6 ms |
| Delist it | 0.6 ms |
| List it by a factory creation | 0.8 ms |
| The Issue repair checks 1,000 of its lines | 1.5 ms |
| A sales rewind deletes its newest 50,000 lines | 8.1 ms |
| A collections rewind deletes the creation | 0.8 ms |
| Move its creation time past half its lines | 138 ms |

A recomputation scans the issuer's unchecked lines up to its first owed one,
so the last case pays for the 50,000 lines before the new creation time.

**Seed:** the object pass's seed of the changed keys is the old comparison,
96 buffers on the development data. The seed of the owed issuers reads the
unchecked lines, of which the development data has none.

## Marketplace v1 items before listing enrichment

On a PostgreSQL 17.6 fixture, selecting 24 unfiltered items after joining their current listings took 585.44 s with 66,714,255 shared hits and 156,638 reads. The plan ran its per-item listing lookup 12,432 times. Selecting the ordered network, contract and numeric item IDs first reduced that to 24 lookups, 25.43 ms, 699 shared hits and 172 reads. The two queries returned the same 24 full rows in the same order. Both measurements used 16 MiB of session work memory. Sale filters, searches and sorting by listing time still use enrichment to choose the page.

## Catalogue ID batches and primary offers

Two batches of 34 approved IDs were replayed on an isolated PostgreSQL 18
snapshot with 12,432 items and 18,262 raw item legs. Both queries used the
captured trade cursor time and the same MANA/USD input of 1. The first batch
took the newest items. The second took keys with eligible primary offers.

| Batch | Original generic plan, buffers | Keyed generic plan, buffers | Keyed execution after database restart |
| --- | ---: | ---: | ---: |
| Newest, zero eligible offers | 1,685 | 581 | 0.47 ms |
| All 34 with eligible offers | 11,357 | 2,178 | 3.18 ms |

Buffers sum shared hits and reads. Each populated page made 34 lookups on the
contract/item index. Its ERC-721 validity check ran 34 times, after finding
matching primary legs. Each newest-page lookup missed and made zero ERC-721
probes. Sorting the populated batch by credit price used 34 keyed lookups
and 2,280 buffers, down from 10,527. A separate read of the active catalogue
found 1,390 approved contract/item keys with raw legs, a 99th percentile of
eight legs and a maximum of 15. Both full result sets and their order matched
the original, including
seven-row pages at offsets 0, 14 and 35. Restart timings used a separate local restore of the same snapshot with request
IDs selected beforehand. On the populated batch the original took 39.66 ms. The operating system retained its file cache.

## Items routes' served rows (2026-12-05)

**What changed:** the items routes' statements now check each row's chain and
testnet proof (`items::ServedItems`), and the new `items_served_idx` keeps the
unfiltered totals index-only.

**Method:**
- The data is a copy of the development deployment's catalogue, trade, coupon
  and cursor tables, read in one snapshot on 2026-12-04. It holds 12,555 items:
  - 438 on Ethereum (chain 1);
  - 12,117 on Polygon (chain 137);
  - 11,854 of them approved.
- The copy was loaded into a database built from `schemas/` (PostgreSQL 17.6,
  128 MiB shared buffers).
- Each prepared statement was replayed at a fixed clock with the live trades
  CTE, as the deployment runs it.
- **Before:** the statement without the chain check and with the newest-offer
  lateral, without the index.
- **After:** this statement, with the index.
- A warm run read once beforehand. A cold run restarted PostgreSQL and evicted
  the database's files from the OS cache.

| Statement | Warm buffers before → after | Cold reads before → after | Cold ms before → after |
| --- | ---: | ---: | ---: |
| `/v3/catalog/items?first=24`, page | 810 → 813 | 164 → 164 | 12.9 → 13.1 |
| `/v3/catalog/items?first=24`, total | 36 → 13 | 36 → 13 | 2.1 → 1.1 |
| Creations of a creator with 777 items, page | 6,351 → 6,354 | 1,487 → 1,487 | 99.7 → 101.5 |
| Creations of a creator with 777 items, total | 217 → 217 | 217 → 217 | 12.8 → 12.8 |
| Worn items, 12 Polygon URNs, page | 107 → 110 | 37 → 37 | 3.2 → 3.1 |
| Worn items, 12 Polygon URNs, total | 26 → 26 | 19 → 19 | 1.4 → 1.3 |
| `/v1/items?first=24`, page | 1,641 → 1,619 | 1,249 → 1,227 | 11.1 → 10.9 |
| `/v1/items?first=24`, total | 34 → 13 | 34 → 13 | 2.1 → 1.2 |

**Results:**
- **Without the index**, the chain check turned both unfiltered totals into a
  sequential scan of the table's 1,160 pages.
- **The index:** 104 kB. It built in 15 ms.
- **Rows:** every page returned the same rows before and after, apart from the
  new `chain_id` column. Every row of the copy is on its network's mainnet
  chain.
- **Offers:** for every approved item of the copy, the cheapest open item
  order and the newest by id were the same order.

## Marketplace catalogue mirror proof

`catalyst_catalogue_mirror_proof_outcomes_total` counts mainnet proof
attempts by `mirror`, `network` and `outcome`. `proof_rejected` records
a conflicting chain or block hash. `graph_unavailable` records a failed
graph query or a graph response without usable block metadata.
`proof_skipped_rpc_unavailable` records an unpinned graph pass started
after the RPC retry window elapsed. `rpc_auth_failed` counts HTTP 401/403
responses and accompanies the error log for the configured RPC.

For Ethereum v1 royalty attribution, a local PostgreSQL fixture saved 64
collections and 1,000 items. The tables and indexes occupied 32 KiB and
168 KiB. Publishing an unchanged full sweep took 0.56 ms for collections
and 1.89 ms for items on the measured run. The publication leaves unchanged
attribution rows in place and replaces the rows a completed sweep changes.

## Marketplace trades page and exact count

A PostgreSQL 17.6 fixture had 157,686 served trades. With 16 MiB of work memory, a 24-row page carrying the exact count in a window took 2.92 s, hit 412,492 shared blocks, read 8,623 and wrote 4,332 temporary blocks. Reading the 24 ordered rows separately took 0.10 ms (34 shared hits, 3 reads). The exact count took 1.67 s (268,411 shared hits, 5,631 reads). Neither statement wrote temporary blocks. The two statements share a repeatable-read snapshot. A short page with a known end gives the exact total directly.

## Unfiltered Marketplace order browse (2026-11-27)

A local PostgreSQL 17.6 fixture on Apple Silicon held one million legacy
orders, including 130,435 stored open and 10,032 unexpired open rows, and
25,300 v3 trades with 5,060 active listings. Each repetition for
`/v1/orders?first=24` ran the prepared legacy page, both per-network capped
counts, and the v3 leg. With forced generic plans over 20 warmed
repetitions, the median went from 787 to 119 ms, p95 from 1,973 to
160 ms, and the maximum from 1,978 to 160 ms. The first execution before
and after took 813 and 144 ms. Eight order runs in a mixed four-client
probe had a median of 200 ms and a maximum of 228 ms.

`EXPLAIN (ANALYZE, BUFFERS, SETTINGS)` showed the old v3 leg checking
thousands of listings before sorting. The read now walks candidates in
creation order and checks eligibility before applying the same cap.
The legacy count probes the open-expiry index first and reads unexpired
terminal orders to fill the rest of the cap. All four prepared statements
returned identical rows and counts to the baseline. These are local SQL
timings, with no schema or writer changes.

## Published sales reads

`catalyst_shop_activity_partial_sales_total{reason}` counts each activity response that omitted sales once. The reasons are `busy` for an exhausted seller permit, `snapshot` for a failed publication read, `read` for a failed role query, and `disabled` when the process does not serve the sales index. Both roles share one publication.

A PostgreSQL 17 fixture held one million synthetic sales across Ethereum and Polygon, plus 32,000 sales for a single seller. The account plan used 40,004 published account totals and the creator plan included 9,900 mints. Timings are SQL execution times from local `EXPLAIN (ANALYZE, BUFFERS)`, measured with the publication present. The request statement budget is 10 seconds.

| Read | Execution time |
| --- | ---: |
| First sales page in timestamp order, with total | 12.0 ms |
| Seller summary, 100 matching sales | 615 ms |
| Buyer page, 34 matching sales | 2.8 ms |

A larger fixture included 5.3 million collection mint events, 6,200 factory creations and creator transfers, and 5.3 million NFT transfer events alongside one million sales. The accounts page took 8.00 s with 16 MiB of work memory, the lifetime creator ranking took 6.25 s, and an indexed token lookup took 0.282 ms. Creator lookups used the collection replay index in both directions. The separate partial creator wallet indexes occupied 64 KiB each on the fixture.

To measure the creator-position lookups separately, a PostgreSQL 17.6 fixture held 620,000 events across 6,200 collections, including 1,550 creatorship transfers. Two local `EXPLAIN (ANALYZE, BUFFERS)` runs of the preceding and following transfer lookups for 20,000 mint positions took 666 and 895 ms with the replay index. Both lookups used `collection_event_creatorship_position_idx` after it was added and took 52 and 47 ms. The partial index occupied 160 KiB. These runs measure the attribution probes; the rankings also read sales and aggregate results.

The complete default week creator ranking ran on PostgreSQL 17.6 with 5.3 million collection Issue events, 6,200 factory creations, 3,100 creatorship transfers, and one million published sales across both mainnets. The ledger contained 9,900 priced mints, 187 in the week. With 16 MiB of work memory and a 10-second statement timeout, `EXPLAIN (ANALYZE, BUFFERS)` took 7,077 ms when the query enriched all one million sales. Restricting the period read to mints used `sale_asset_read_kind` on both networks and took 690 and 215 ms in two runs. The first run hit 117,261 shared buffers and read 36,712, down from 8,377,416 hits and 153,491 reads. The query returned 100 creators with both completeness flags clear. Older mints supplied cumulative relationships without payment lookups.

The timestamp and price indexes occupied 54 MiB and 114 MiB on the sales fixture. Daily sale counts supply the total for unfiltered pages. Filtered sales count up to the page window cap. Indexed wallet and item lookups narrow rows before enriching them with payment evidence. Accounts, rankings and volume have a 30-second cache keyed by checked publications.

## Wallet activity transfers

A synthetic PostgreSQL 17.6 fixture on a laptop held 5M Polygon and 1M Ethereum transfers in `shop.nft_event` among 400,000 wallets. 30% of them settled a sale, giving 1.83M single-asset executions in the sales ledger. The older half of each network's transfers had no transaction hash. Timings are for the leg's statement on one network: both sides capped at 500, with the public-sale checks against the ledger. The leg runs the two networks concurrently.

| Index | Size | Concurrent build | Build in the migration transaction |
| --- | ---: | ---: | ---: |
| `nft_event_transfer_from_idx` | 601 MB | 35.6 s (first build, cold cache) | 15.7 s |
| `nft_event_transfer_to_idx` | 601 MB | 14.7 s | not measured |

| Wallet | Network | Rows returned | Cached | Cold |
| --- | --- | ---: | ---: | ---: |
| 400 transfers | Polygon | 232 | 8.4 ms | 128 ms |
| 400 transfers | Ethereum | 42 | 9.0 ms | 37 ms |
| 50,000 transfers, 90% of them sales | Polygon | 1,000 | 78 ms | 1.15 s |
| 50,000 transfers, 90% of them sales | Ethereum | 668 | 38 ms | 1.53 s |
| Three random wallets | Polygon | 19 to 25 | 1.1 to 2.2 ms | 18 to 24 ms |

Each side walks its index in the order the activity merges in (time, then position), with no sort step. On Polygon, each side of the 50,000-transfer wallet walked about 4,800 index rows to find 500 transfers that were not sales. Each walked row made one `sale_asset_read_token` probe and, when it found a sale, one probe of the execution's primary key. Other agents' builds were running during these measurements.

### LAND and Estate transfers

A synthetic PostgreSQL 17.6 fixture on a laptop held 1.05M `land_authz.authz_event` rows over blocks 4.9M to 20.65M. A third of them were transfers: 280,000 LAND and 70,000 Estate among 60,000 wallets, a tenth of them mints. 109,500 of the transfers settled a priced MANA sale in their transaction. The heavy wallet had 2,500 transfers on each side, and 90% of them were sales. The table took 293 MB.

| Index | Size | Concurrent build |
| --- | ---: | ---: |
| `authz_event_transfer_from_idx` | 32 MB | 0.48 s |
| `authz_event_transfer_to_idx` | 32 MB | 0.46 s |
| `authz_event_transfer_unrepaired_idx`, every transfer due (right after the step) | 7.5 MB | 0.22 s |
| `authz_event_transfer_unrepaired_idx`, none due | 8 kB | 0.14 s |

| LAND read, both sides capped at 500 | Rows | First run | Repeated |
| --- | ---: | ---: | ---: |
| 23 transfers | 15 | 6.5 ms | 0.9 ms |
| 5,000 transfers, 90% of them sales | 500 | 94 ms | 17 to 30 ms |

On the heavy wallet each side read its 2,500 rows through its index (a bitmap scan and a sort at that size) and made one `sale_asset_pkey` probe per row. The readiness probe (at the time an `EXISTS` over the due set) took 0.05 ms on this fixture. The probe is an ordered read; the next paragraph has why.

On dcl.dev on 2026-12-09 (PostgreSQL 18.6), the log held 498,180 rows. 310,314 of them were transfers, none of them due. That `EXISTS` read the whole log: a sequential scan of 16,925 buffers, 120 to 277 ms warm, and 1.04 s and 1.59 s in the slow log. The planner expected 189,979 matching rows: the share of transfers (0.622) times the chance of a NULL sender or hash, each 0.378 and taken as independent (0.613), which is 0.381 of the log. Every NULL sender and hash belonged to another kind. With `ORDER BY block_number LIMIT 1` inside the `EXISTS`, the plan was the same scan. The ordered read on its own walked `authz_event_transfer_unrepaired_idx`: 6 buffers, 0.03 ms. The repair's next-row read (`min(block_number)`) took the same index, also 6 buffers. Its unfilled-row check runs only inside a repair. On the densest 50,000-block window it walked the primary key: 34,161 buffers, 17 ms. Deployed on dcl.dev, at 2026-12-09 14:44:56Z the probe planned as a `Limit` over an Index Only Scan of `authz_event_transfer_unrepaired_idx`: 6 buffers, 0.055 ms, though the planner still estimated 189,979 rows.

The repair, with every transfer due: the next due row took 4.1 ms; one 50,000-block window's `UPDATE` of 1,111 rows took 20 ms; the check for an unfilled row took 0.4 ms. The fixture's history is about 322 windows. Each costs two header reads and at least one `eth_getLogs`. At the defaults (`LAND_AUTHZ_INDEX_REQUESTS_PER_PASS` 50, which counts the repair's header reads, a pass every 120 s), an idle pass leaves room for about 15 windows. The repair then takes about 22 passes, some 45 minutes, unless the endpoint narrows the ranges. That estimate is not a measurement against a real endpoint. Other agents' builds were running during these measurements.

## Sepolia LAND authorization replay

On 2026-11-26, a single leased `catalyst index` worker at
`bb10e59289e1311ed88476c8692534334963de5c` replayed Sepolia LAND and Estate
into an empty PostgreSQL 17.6 database using Decentraland's public Sepolia
RPC. The first publication took 2.70 s from worker launch, excluding
compilation and initial schema application. The completed job pass took
1.99 s. It ran immediately on startup with 12 confirmations and a
200-request per-pass budget.

| Measurement | Result |
| --- | ---: |
| First block | 3,831,219 |
| Published block | 12,217,105 |
| Blocks covered, inclusive | 8,385,887 |
| Authorization events | 6,658 |
| Estate metadata events | 52 |
| Token rights | 4,116 |
| Account rights | 51 |
| Estate memberships | 851 |

The published cursor hash matched the Sepolia header at 12,217,105
(`0x3b4a18568ecdfb3989f148294617774906ae5db307118e560094b173b9f45e53`).
Separate measurements depend on RPC range limits and latency.

## Default Marketplace catalog reads (2026-11-27)

The baseline is `de3fb2cd3`. A disposable PostgreSQL 17.6 database on
Apple Silicon used 128 MiB shared buffers and 4 MiB work memory. The
synthetic fixture held 3.5M NFTs, 102,000 items, 5,100 collections, and 1M
legacy orders. Of 130,435 stored open orders, 10,032 were unexpired at the
query clock.

The table gives milliseconds for the prepared SQL, before and after,
over 20 warmed repetitions with one client and forced generic plans.
Every request has `first=24`. The first execution follows statement
preparation, with buffers carried over from setup and earlier reads.

| Read | First before / after | p50 before / after | p95 before / after | Max before / after |
| --- | ---: | ---: | ---: | ---: |
| Catalog, default | 4,594 / 1,442 | 1,994 / 718 | 2,393 / 1,211 | 2,433 / 1,457 |
| Catalog, Polygon | 1,766 / 370 | 2,344 / 313 | 3,511 / 443 | 3,633 / 456 |
| Catalog, Polygon wearables on sale | 2,038 / 216 | 1,533 / 201 | 1,956 / 245 | 2,346 / 254 |
| Catalog, newest | 1,489 / 170 | 2,361 / 142 | 4,022 / 190 | 4,375 / 190 |

`EXPLAIN (ANALYZE, BUFFERS, SETTINGS)` of custom and generic plans
showed that the combined legacy aggregation could scan the NFT table and
evaluate Ethereum wearable joins for Polygon orders. Each network now
resolves its own item key and probes the NFT primary key. Ethereum
resolves the wearable by URN once it knows the token. All four paired
prepared statements returned identical rows and counts. The queries use
existing indexes and add no storage or write work.

These measurements cover SQL on the local fixture. End-to-end latency
after deployment has yet to be measured.

## Polygon catalogue resale ranking (2026-11-27)

A synthetic PostgreSQL 17.6 fixture held about 12,000 Polygon items,
5.28M Polygon NFTs, and 1.02M Polygon legacy orders. About 69,700 orders
were live and 138,400 were expired with a stored open status. Live orders
covered about 2,100 items, with about 1,050 orders at the 99th percentile
of items with a live order. The database used 128 MiB shared buffers and
4 MiB work memory.

The prior Polygon first page hit the 10-second statement timeout. An
execution with a 30-second bound took 10.57 s. It made about 69,700
NFT primary-key lookups and 55,800 individual checks for transfers above
the published fold. PostgreSQL attributed 9.64 s of shared read time to
those lookups. The expiry index filtered the expired orders before the
ownership probes.

The catalogue sorts live book rows by contract and token before making
the NFT lookups. It reads at most 1,025 events above the published NFT
fold in one range scan and checks the transfer keys from that read. If a
1,025th event exists, the query uses its per-token check. The empty-tail
plan used one event range scan and zero per-token event scans.

| Prepared Polygon page | Plan | p95 before / after |
| --- | --- | ---: |
| Default, first 24 | Custom | 2.66 s / 1.94 s |
| Default, first 24 | Generic | 3.50 s / 1.74 s |
| On-sale wearables, first 24 | Custom | 3.49 s / 1.84 s |
| On-sale wearables, first 24 | Generic | 3.81 s / 1.91 s |

Each p95 uses 20 warmed, alternating prepared SQL executions per variant
with one client. The paired result rows and totals matched. These are
local SQL timings. Production latency depends on its cache and storage.

## Primary related catalogue rail (2026-11-27)

A local PostgreSQL 17.6 fixture held 69,712 live NFT resales, 9,131 live
primary trades, and an equal number of expired trades. The generated
query asked for 15 related primary listings over the synthetic Polygon
catalogue. Its first execution hit the 10-second statement bound. With a
30-second bound, the old query ran 69,712 NFT lookups and 69,712 post-fold
transfer checks before discarding the resales.

The related query applies the requested listing kind inside the shared
trade CTE, ahead of the ownership and trade proofs. The primary rail's
custom and generic plans each performed zero NFT and transfer probes.

| Prepared primary rail | Before | After |
| --- | ---: | ---: |
| Custom plan | 8.09 s | 0.52 s |
| Generic plan | 4.56 s | 0.51 s |

These single-execution SQL timings reflect the local cache state.
Primary, secondary, and mixed rails returned byte-identical pairs of
15 rows in both plan modes, including listing counts and prices.

## Seller and item lookups in v3 listings

A single-client PostgreSQL 17.6 fixture replay compared the v3 listing reads with the catalogue's per-route trade verification predicates in place. Lowercasing the stored signer scanned 1,296,035 shared hits and read 14,798 blocks for an absent seller (1.52 s). Using the normalized seller parameter directly returned the same empty page in 3 ms with 3 reads. For a seller with three listings, the plans took 2.42 s and 2.71 ms respectively. The table enforces lowercase signers.

Both queries matched the same network, contract and decoded item ID. Keeping that existing predicate inside a per-trade lateral lookup reduced the 24-listing legacy page from 1.94 s to 0.38 s (shared hits 1,363,952 to 683,156) and the shop page from 9.16 s to 6.76 s (2,990,664 to 2,676,442). The related page already probed the item primary key in the baseline plan and both runs took about 10 s. All four feeds returned identical ordered rows, including published totals. Omitting the decoded item ID produced 18 rows for the three-listing seller.

On the unified catalogue without contract selection, both item joins performed 44,570 native and 3,862 legacy item probes. Four creator/search comparisons across grouped items and listings returned identical pages and totals. On creator-filtered listings, three alternating runs per shape measured median 5.32 s with the ordinary join and 5.70 s with the lateral fence. The first can discard other creators inside the item scan. Creator filters retain that ordinary join. With a name search, listings took 11.57 s and 9.85 s and grouped items took 5.62 s and 4.73 s respectively. These are local timings.

## Legacy catalogue listing sorts

The reconstructed two-network fixture held 12,432 items, 5.50M NFTs,
1.17M legacy orders and 70,648 live orders. The Rust builders ran on it
in read-only snapshots at a fixed clock. Each request compared the
previous full query with the per-item rank and the page details. Rows and
exact totals matched for all 60 combinations: six filter sets, offsets
0, 24, 37, 500 and 20,000, and both networks or Polygon alone.

The full query checks NFT ownership for every live order. The rank checks
each item's orders in sort order until one passes, and the details check
every order of the 24 selected items:

| Wearable or emote page, both networks | NFT lookups before | NFT lookups after |
| --- | ---: | ---: |
| Wearables, recently listed, on sale | 70,648 | 20,053 |
| Wearables, recently sold, on sale | 70,648 | 936 |
| Emotes, recently listed, on sale | 70,648 | 5,262 |

| First page, both networks | Warm median before | Warm median after |
| --- | ---: | ---: |
| Wearables, recently listed, on sale | 231 ms | 212 ms |
| Wearables, cheapest, on sale | 231 ms | 215 ms |
| Wearables, recently sold, on sale | 226 ms | 97 ms |
| Wearables, recently listed | 233 ms | 206 ms |
| Emotes, recently listed, on sale | 212 ms | 106 ms |

Each median uses four alternating executions per variant. Without the
fence on the live Polygon orders, the emote rank reached orders per
candidate through the contract index and filtered 575,718 rows. That
page took 473 ms against 267 ms before. With the fence, every rank reads
the 69,712 live Polygon orders once and joins them by hash.

## Unscoped legacy catalogue price ranking

The two-network fixture added 438 Ethereum items, 217,358 NFTs, and
142,024 legacy orders (936 live) to the Polygon fixture above. For
`/v1/catalog?first=24`, the existing query checked 70,648 NFT owners
across both books. The price-prefix query and page detail query together
checked 21,190. The generic plan read 110,350 shared blocks before the
change and 64,532 after it. Temporary blocks fell from 1,437 to zero.

| Prepared two-network first page | p95 before | p95 after |
| --- | ---: | ---: |
| Custom plan | 532 ms | 295 ms |
| Generic plan | 571 ms | 278 ms |

Each p95 uses 20 warm, alternating executions per variant. The new
timings include both SQL statements. At offsets 0, 37, 500, and 15,000,
the rows and exact totals matched the original query in both plan
modes. The first two offsets used the price prefix. At offset 500
the prefix could not prove the page, so the reader used the full query.
Deep offsets such as 15,000 go straight to the full query.

## Scoped Polygon catalogue price ranking

On the same synthetic catalogue, the Polygon-only cheapest page for 24
items used 69,712 NFT lookups on the full query and 21,190 across the
price prefix and detail queries. The generic plan's shared blocks read
fell from 104,910 to 63,708 and temporary writes fell from 3,056 blocks
to zero. The initial custom EXPLAIN took 6.66 s for the full query and
0.63 s for the two statements together.

| Prepared Polygon first page | p95 full query | p95 prefix and details |
| --- | ---: | ---: |
| Custom plan | 867 ms | 542 ms |
| Generic plan | 804 ms | 472 ms |

Each p95 uses 20 warmed, alternating executions per variant. Under both
plan modes, the rows and totals matched at offsets 0, 37, 500, and 15,000.
The first two offsets used a proved price prefix.

## Unified catalogue primary item page

The synthetic two-network catalogue held 5.50M NFTs, 69,712 live resale
trades, 9,131 live primary trades, and an equal number of expired trades.
The grouped primary page with 12 items sorted by newest used to verify
69,712 NFT owners before rejecting the resale rows. Applying the listing
kind to the open-trade read eliminated those lookups. The initial custom
EXPLAIN took 7.42 s with both trade kinds and 0.95 s with primaries alone.

| Prepared primary page | Warm median before | Warm median after |
| --- | ---: | ---: |
| Custom plan | 5.07 s | 0.62 s |
| Generic plan | 4.67 s | 0.63 s |

Each median uses six alternating executions per variant. The full rows
and totals matched at offsets 0, 12, 480, and 20,000 in both plan modes.

### Open-trade index and per-kind reads (2026-12-04)

**The fault.** On the dev database, each default feed statement read every received trade asset (63,102 rows), then probed `trades_pkey` once per asset to test the trade's kind and expiry. That probe node cost 263,665 of the statement's 285,841 buffers, 11,257 of them in the verdict check it ran on each unexpired trade, and 668 trades survived it. The listable check also read the trade-events cursor once per unexpired trade.

**The fix.** `idx_trades_type_expires` lets a read of item orders start from the 1,428 unexpired ones. A read of both kinds reads each kind apart, and the NFT-order arm starts from `idx_trade_assets_received_usd`. The cursors are read once per statement. See [DATABASE.md](DATABASE.md#shop-open-trade-feeds-that-name-no-contract).

**Method.** I copied the trade, catalogue, coupon and cursor tables of the dev database, read in one snapshot on December 4, into a database built from `schemas/` (PostgreSQL 17.6, 128 MiB shared buffers). They held 81,255 trades: 1,428 unexpired item orders, 668 of them listable, and 19,532 unexpired NFT orders, none paid in USD-pegged MANA. I replayed the six default feeds and the deals rail at a fixed clock with their captured binds: before, the statements the dev deployment ran, without the indexes; after, this tree's statements with both indexes. A warm run read once beforehand. A cold run restarted PostgreSQL and evicted the database's files from the OS cache first. These are laptop times without HTTP.

| Statement | Warm buffers before | Warm buffers after | Cold reads before | Cold reads after | Cold before | Cold after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| All, both kinds | 282,273 | 35,321 | 14,325 | 4,735 | 609 ms | 283 ms |
| Wearables, both kinds | 281,838 | 34,886 | 14,325 | 4,735 | 786 ms | 245 ms |
| Emotes, both kinds | 280,630 | 33,678 | 14,325 | 4,735 | 690 ms | 226 ms |
| All, primary | 282,273 | 29,172 | 14,325 | 4,308 | 632 ms | 240 ms |
| Wearables, primary | 281,838 | 28,737 | 14,325 | 4,308 | 628 ms | 223 ms |
| Emotes, primary | 280,630 | 27,529 | 14,325 | 4,308 | 603 ms | 211 ms |
| Deals rail (12, primary) | 280,553 | 27,452 | 13,500 | 3,483 | 583 ms | 212 ms |

Each statement made 63,102 `trades_pkey` probes before. After, a primary read makes none, and a read of both kinds makes 746 from the USD-pegged payments index. The cursor reads fell from about 3,400 buffers to 8. The rest is spent per unexpired trade (its verdict) and per listable trade (its assets, item and collection), and in the store-mint branch, which reads `shop.items`. Under a forced generic plan the reads chose the same indexes.

**Results didn't change.** Each statement returned the same rows before and after. With the previous SQL, the LAND map, a contract-scoped catalogue read, trending's enrichment and three `/v3/catalog/items` reads kept their plans and buffers whether or not the two indexes existed. With this change, trending's item lookup by key (`build_items_by_keys_sql`) passes reads like the feeds, so it reads each kind apart too, and its plan and buffers can change; its rows don't.

**Size.** `idx_trades_type_expires` is 952 kB and built in 61 ms with the heap cached; `idx_trade_assets_received_usd` is 40 kB and built in 8 ms.

### Item offers: the refresh and its revisit gauges (2026-12-07)

The item offers (DATABASE.md, "The item offers") keep the grouped item reads' offers decided. The index process exports:

| Family | Kind | What it counts |
| --- | --- | --- |
| `catalyst_shop_item_offer_refreshes_total{reason}` | counter | publications, by reason (`state`, `rebuild`, `keys`: a full build; `journal`: the mapped keys), and `stood_down` |
| `catalyst_shop_item_offer_refresh_failures_total` | counter | passes that failed and rolled back |
| `catalyst_shop_item_offer_copied_total{kind}` | counter | identities the legs drains copied into the journal (`trade`, `asset`, `nft`, `rebuild`) |
| `catalyst_shop_item_offer_keys_redecided_total` | counter | item keys a keyed refresh re-decided |
| `catalyst_shop_item_offer_journal_entries` | gauge | entries the last pass consumed |
| `catalyst_shop_item_offer_heap_pages` | gauge | `shop.item_offer`'s heap pages after the last publication: what every grouped read will scan |
| `catalyst_shop_item_offer_nft_offers` | gauge | stored NFT offers after the last publication |

The API process exports the reads' paths:

| Family | Kind | What it counts |
| --- | --- | --- |
| `catalyst_shop_item_offer_reads_total{path}` | counter | grouped item reads (`groupBy=item`) that answered: `offers` when the gate served them from the offers; otherwise the clause that sent them live (`state`, `trade_events`, `legs_state`, `over_journal`, `owed_rebuild`, `owed_collection`, `over_keys`, `over_rows`, `clock`), `gate_error` when the gate failed, `legacy_secondary` for a read of MANA resales, or `off` while `ITEM_OFFER_READS` is off |

**The reads' bar.** The offers should serve at least 99% of grouped reads over a day: `sum(rate(catalyst_shop_item_offer_reads_total{path="offers"}[1d])) / sum(rate(catalyst_shop_item_offer_reads_total{path!~"off|legacy_secondary"}[1d]))`. Each other path is today's statement, past a second cold. If `owed_collection` passes 0.5% of grouped reads, map collections at the gate in statements of their own (DATABASE.md, "A collection's change owes the read").

**Revisit thresholds; alert on both gauges.** 294 heap pages and 0 stored NFT offers on the dev database (2026-12), where a read takes about 1,950 buffers and 65 ms warm. Revisit the design when the heap passes 1,000 pages (about 6,600 buffers and 0.26 s of CPU a read; DATABASE.md, "Known limit", gives the per-page and per-offer costs) or the stored NFT offers pass 16: each costs every grouped read up to four random touches of its token's checks. At 1,000 pages and 16 stored NFT offers, the worst read the gate admits is about 0.69 s cold in DATABASE.md's model, at 0.54 ms a cold read. `CatalystItemOfferHeapLarge` and `CatalystItemOfferNftOffersHigh` (`infra/monitoring/index.rules.yml`) warn the operators once either gauge stays past its threshold for 15 minutes, on the instance that holds the refresh's lease: its `dcl_job_last_success_timestamp_seconds{worker="item-offer-refresh"}` within 120 s, matched within its cluster. An instance that lost the lease keeps exporting the gauges of its last pass, frozen; it stops warning within 120 s, and the new holder's own gauges take over (`index.test.yml`). When no instance of a cluster has finished a refresh for 10 minutes, both go quiet and `CatalystItemOfferRefreshStale` warns after 5 more. It also warns when a cluster's index targets are up and none exports a finished refresh for 5 minutes. Only the lease holder exports one, so that's a holder that died with nobody taking over, or a deploy whose first refresh never finished. A new process takes the lease within about 30 s and refreshes in under a second, so a deploy stays inside the 5 minutes. Meanwhile the gated reads go live as the journal grows past the gate's budget.

**The journal's input rate, on the dev database.** In three snapshots of every item and collection 76 s apart, 0 changed a column the offers decide on or store, 438 items and 42 collections changed other columns only (which journal nothing), and 9 items and 1 collection were inserted. In 119 of 120 one-second samples the legs journal held no visible entry.

**The mapping's reads.** `the_mappings_read_only_open_accepted_legs` seeds a contract with 50 expired item orders, 1 open one and 2,000 legacy resales: its `collection` entry reads `trade_listing_legs_offer_item` and fetches at most 9 legs from the heap, since the expired ones are skipped inside the index. After deploy, the dev database measures the `nft` and `collection` mappings on its busiest contract and heaviest tokens, against 24 touches each.

**The publication.** A pass analyzes its staged candidates, then pairs each stored offer with a candidate by key before comparing the whole row. `a_publication_pairs_its_rows_by_key` measured it on local PostgreSQL 17.6, over two runs. It seeds one contract's store items plus 5 item orders: 3,000 items in the committed test, 20,000 for this measurement.

| At 20,005 stored offers | Plan on `shop.item_offer` | Time | Shared buffers |
| --- | --- | --- | --- |
| The full build, decision included | | 240 to 294 ms | |
| Its delete | hash anti join over one scan | 29 to 34 ms | 636 |
| Its insert check (the insert repeats it) | hash anti join over one scan | 36 to 75 ms | 636 |
| A keyed pass of 10 keys: the keys' delete | `item_offer_key` | 0.1 ms | 40 |
| The keyed pass: the moved legs' delete | `item_offer_trade` | 0.03 ms | 2 |
| The keyed pass: its insert check | `item_offer_key` | 0.05 ms | 60 |

The whole-row comparison alone can drive no hash join and no index. On it, each statement is a nested loop over both sides. At 3,005 offers, the full build's delete compared 4.5 million pairs in 759 ms, against 3 ms paired by key, and the cost grows with the square of the table. A keyed pass's insert check was planned as a scan of the whole table. Without the analyze, a keyed pass's insert check hashed its 15 candidates against a scan of all 95 pages, because an unanalyzed temporary table is planned at a page's worth of rows.

## Trade verdict fold (2026-12-05)

**The fault.** Each trade-events pass on the dev database, about four a minute per network, tested every trade of the network against its verdict to find the ones never folded. On December 5 that arm found none, yet it read 274,481 buffers on Polygon (186 ms) and 66,553 on Ethereum. All 81,420 verdicts were folded, and the trades without one name no walked network. The signature arm, a join, also hashed every trade when the planner expected many events past the cursor: 7,670 buffers on Ethereum with a custom plan, and 12,265 on each network with a generic plan (189 ms on Polygon, 4,600 blocks read from disk).

**The fix.** The fold reads the trades never folded from `shop.trade_fold_queue`, which a trigger fills on insert, and the verdicts waiting for a refold from `trade_chain_state_unfolded_idx`. The signature arm looks up each event's trade by its unique hash. See [DATABASE.md](DATABASE.md#shop-trade-verdicts).

**Method.**
- **Dev database.** Read-only: the arms other than the never-folded one, before and after, as SELECTs with the cursor's `since`. The queue and the new index don't exist there yet.
- **Local copy.** The whole statement, before and after, inside a rolled-back transaction, on a copy of the dev database's trade tables (December 4 snapshot, 81,255 trades) built from `schemas/`.

| Statement | Plan | Polygon before | Polygon after | Ethereum before | Ethereum after |
| --- | --- | ---: | ---: | ---: | ---: |
| Other arms (dev database) | custom | 13 | 8 | 7,670 | 13 |
| Other arms (dev database) | generic | 12,265 | 13 | 12,265 | 13 |
| Whole fold (local copy) | custom | 273,615 | 11 | 66,282 | 17 |
| Whole fold (local copy) | generic | 273,618 | 17 | 66,282 | 17 |

An idle pass on the local copy ran in under 1 ms after, against 20–250 ms before across runs. With 100 new Polygon trades queued in a rolled-back transaction, both statements folded all 100; main's read 276,352 buffers and this one 2,814, about 28 per new trade.

**Results didn't change.** A test runs main's statement and this one on the same database, rolling back main's. It covers new trades, an idle pass, new events, a new digest, a rewind, a rebuild and deleted trades, on both networks. Both statements write the same rows and leave the same verdicts.

**Not measured.** The whole statement on the dev database, which needs the deploy. The trigger's cost on a bulk trade import, which is one extra INSERT per statement.

## Latest sale per token

The fixtures below are synthetic, measured on a laptop with PostgreSQL 17.6 while other builds were running. Treat the ranges as an order of magnitude.

The backfill was measured on a ledger of 3M Polygon and 600,000 Ethereum single-asset sales spread over each network's history, 5% of them unpriced. Each 5,000,000-block window is one `INSERT ... SELECT DISTINCT ON` into `shop.nft_last_sale`, the statement a fold pass runs:

| Network | Windows | Rows per window | Time per window | Total |
| --- | ---: | ---: | ---: | ---: |
| Polygon (blocks 15.2M to 78.2M) | 13 | 226,000 (the last 136,000) | 3.3 to 10.3 s | 78 s |
| Ethereum (blocks 4.9M to 20.9M) | 4 | 50,000 (the last 32,000) | 0.7 to 1.8 s | 4.6 s |

The 525,000 resulting rows took 518 MB, with the primary key and the two secondary indexes the table had then. The index on `(network, sold_at DESC)` has since been dropped.

`/v1/nfts?sortBy=recently_sold` was measured on a seed shaped like the one in DATABASE.md's /v1/nfts measurements: 3M Polygon tokens over 100,000 items of 5,000 collections, 200,000 Ethereum v1 tokens, 300,000 names and 90,000 parcels. 0.2% of the tokens had a legacy sold time, and the latest sales covered 20% of Polygon tokens, 10% of v1 tokens, 5% of names and 2% of parcels. Each page is `first=24`, built by `build_nfts_query_for`, three runs:

| Page | Legacy orders only | With the latest sales | Capped total |
| --- | ---: | ---: | ---: |
| `category=wearable` | 3.6 to 5.4 s | 4.5 to 7.1 s | 173 to 319 ms |
| no category (collections, names and LAND) | 4.1 to 4.8 s | 6.0 to 7.0 s | 442 to 604 ms |

Both plans spend most of their time reading every held token: a parallel sequential scan of the 3M Polygon tokens, joined to their items and collections, then a top-N sort. With the latest sales, the Ethereum v1 source probes `nft_last_sale_pkey` once for each of its 200,000 tokens. Measured with `EXPLAIN ANALYZE` on this machine, one wearable page took 6.7 s with legacy orders only and 6.1 s with the latest sales, so the difference stayed within the noise of the shared machine. The recently sold sort now walks the sold tokens instead, through `nft_last_sale_recent_idx`; see [Recently sold](#recently-sold).

## Recently sold

`/v1/nfts?sortBy=recently_sold` walks each source's sold tokens newest first in two parts, then reads its unsold tokens by contract and token:
- the latest sales, through `nft_last_sale_recent_idx`;
- the legacy `OrderSuccessful` times, through `nft_sold_order_idx`, or for LAND from the registries' orders in `nft_event_successful_order`, aggregated per token.

It walks when the page's capped total counts at least 400 candidates per row of the window (`first + skip`), or more than the cap with a window of at most 12,500, and when each sold part of a collection or NAME source fills the window within a budget of half the capped total in index rows. Otherwise, and for an owner's page, it sorts the candidates whole. The fixture is synthetic, measured on a laptop with PostgreSQL 17.6 while other builds and test suites ran, so treat the ranges as an order of magnitude.

The seed is the one in [Latest sale per token](#latest-sale-per-token):
- 3M Polygon tokens over 100,000 items of 5,000 collections;
- 200,000 Ethereum v1 tokens, 300,000 names, 90,000 parcels and 2,000 estates;
- a legacy sold time on 0.2% of the tokens (6,400 held), the 6,000 on Polygon all emotes;
- 50,000 Ethereum `OrderSuccessful` events, 30,000 of them on LAND and estates;
- latest sales on 20% of Polygon tokens (599,574), and 10% of v1 tokens, 5% of names and 2% of LAND (36,933 on Ethereum);
- three items marked `unique`, with 90 tokens between them;
- one more collection of 20,000 tokens, five of them sold, all five older than every other Polygon sale.

Each page is `first=24`, the route's sources, both networks' latest sales admitted unless noted. Each read was timed in three runs after a warm-up, with the whole sort of the same page run between them, so the walk reads a cache the sort has churned. "Walk" is the walked page, one statement; when the walk misses its window, "Sorted after" is the whole sort that follows it. "Sorted whole" is the page read without walking. Both answered the same page in every case. The capped total, which both run first, is not in the times.

| Page | Capped total | Walks | Sorted whole | Walk | Sorted after |
| --- | ---: | --- | ---: | ---: | ---: |
| `category=wearable` | 100,001 | yes | 2.1 to 2.2 s | 23 to 27 ms | |
| no category (collections, names, LAND) | 100,001 | yes | 2.6 to 2.8 s | 137 to 143 ms | |
| `category=wearable`, `skip=200` | 100,001 | yes | 2.3 to 2.4 s | 38 to 41 ms | |
| `category=wearable`, `skip=1000` | 100,001 | yes | 2.7 s | 69 to 87 ms | |
| `category=wearable`, `skip=10000` | 100,001 | yes | 3.1 to 3.4 s | 0.77 to 0.78 s | |
| no category, `skip=10000` | 100,001 | yes | 3.2 to 3.7 s | 1.1 to 1.2 s | |
| `category=wearable`, `skip=12000` | 100,001 | yes | 2.8 to 3.6 s | 0.78 to 0.84 s | |
| `category=wearable`, no latest sales admitted | 100,001 | yes | 1.6 to 1.7 s | 17 to 18 ms | |
| no category, no latest sales admitted | 100,001 | yes | 2.0 to 2.4 s | 88 to 126 ms | |
| `category=wearable&isOnSale=false` | 100,001 | yes | 2.7 to 2.8 s | 60 to 71 ms | |
| `category=emote` | 100,001 | yes | 0.53 to 0.63 s | 0.48 to 0.49 s | |
| `category=emote`, `skip=1000` | 100,001 | yes | 0.51 to 0.58 s | 0.41 to 0.66 s | |
| `category=emote`, `skip=10000` | 100,001 | misses | 0.58 to 0.67 s | 0.65 to 0.71 s | 0.62 to 0.75 s |
| `category=emote`, `skip=20000` | 100,001 | no (window) | 0.61 to 0.69 s | | the same |
| `category=wearable`, `skip=50000` | 100,001 | no (window) | 2.9 to 3.2 s | | the same |
| `category=ens` | 100,001 | yes | 0.19 to 0.22 s | 2 ms | |
| `isLand=true` | 90,000 | yes | 0.34 to 0.37 s | 142 to 160 ms | |
| the collection of 20,000 tokens | 20,000 | misses | 55 to 62 ms | 5 ms | 53 to 56 ms |
| its creator | 20,000 | misses | 86 to 88 ms | 34 to 36 ms | 86 to 93 ms |
| `itemRarity=unique` | 90 | no | 79 to 82 ms | | the same |
| one creator | 1,600 | no | 71 to 103 ms | | the same |
| one collection | 600 | no | 6 to 9 ms | | the same |
| `search` | 330 | no | 0.30 to 0.31 s | | the same |
| an owner's 16 tokens | 16 | no (owner) | 0 to 3 ms | | the same |

Four choices come from earlier runs of this benchmark. The emote miss at `skip=10000` costs more than it did when each part was bounded by a sale time (0.41 s then): it now reads its whole budget of rows before it gives up, which is what keeps the cost bounded whatever the ties.

**The latest-sale part looks each sale's token up on its own** (a `LATERAL` lookup by primary key, `OFFSET 0`). Joined on `(network, contract_address, token_id)`, the planner multiplied the three columns' selectivities. It expected 419 Polygon tokens where 179,832 matched the wearable filter. At a window of 1,024 it read the window as most of the matches, so it hash-joined all 3M tokens to the 600,000 sales and sorted them (6.1 s of the part's 6.7 s). At a window of 24 it walked the index. Looked up one sale at a time, the estimate is one token per sale, and the walk holds at any depth: `skip=1000` took 3.3 to 5.1 s with the join and 123 to 169 ms with the lookup.

**The walk needs enough candidates.** A walk reads about `window × held / candidates` rows of each part before it fills the window; a whole sort reads each candidate once. Walking the 90 `unique` tokens read every latest sale and every unsold token in key order: 13.6 to 14.8 s, against 0.27 s sorted whole. The two meet near `sqrt(window × held)` candidates. That is about 9,000 for 24 rows on 3.5M held tokens, hence 400 per row of the window.

**The walk needs a budget.** The candidate count says nothing about how many of them sold. Walked without a bound, the collection of 20,000 tokens read every Polygon sale before giving up, as the `unique` tokens did. With the budget, a part that does not fill its window within half the capped total in index rows stops the walk, and the page is sorted whole. The deepest windows past the cap don't walk: the emotes are about a tenth of the sales, so at `skip=20000` they need more rows than the budget, and the walk would only add its cost to the sort's.

**The budget is a count of index rows.** Each part reads its index's first rows under a `LIMIT`, a constant the planner can estimate, before any filter. An earlier version bounded each part by the time of its network's budget-th index row instead. Written as a subquery inside the page, that bound's value was unknown to the planner. For the Polygon legacy part (6,000 rows, none of them a wearable), it then chose a parallel scan of every item's tokens, 2.5 s, over the partial index, and `skip=10000` took 3.3 s. Read first as a literal, the time held the plan, but every row sharing that time passed the bound: 20,000 sales at the same second would all be read under a budget of 100.

The indexes, built `CONCURRENTLY` on this seed:
- `nft_last_sale_recent_idx` on `(network, sold_at DESC, contract_address, token_id)`: 73 MB over 636,507 rows (the table is 79 MB, its primary key 89 MB), 1.4 s;
- `nft_sold_order_idx` on `shop.nft (network, sold_at DESC, contract_address, token_id)`, partial on held tokens with a legacy sold time: 768 kB over 6,400 rows, 1.2 s, against a 728 MB table.

## Credits metrics snapshot

The `credits-settlement` pass sets the settlement gauges (`credits_pledges_live`, `credits_pledged_usd_cents`, `credits_usages_unpaid`, `credits_revocations_pending`) from one statement, `shop::credits::metrics::SNAPSHOT_SQL`, every `CHECKOUT_WORKER_INTERVAL_SECS` (30 s by default). It was measured on a synthetic seed on a laptop with PostgreSQL 17.6, three runs of `EXPLAIN (ANALYZE, BUFFERS)`:

| Rows | Live pledges | Unpaid uses | Pending revocations | Time |
| --- | ---: | ---: | ---: | ---: |
| 100,000 authorizations, 90,000 indexed uses (all but 25 settled), 90,000 revocations | 2,000 | 25 | 9,000 | 42 to 45 ms |

The live pledges and their cents are read through the partial `authorizations_expiry_idx` (2,000 rows), and the pending revocations through `revocations_due_idx`. Each is bounded by what is live, not by the table. The unpaid count costs most of the time: a parallel hash anti-join of every indexed use at or below the fold against `usage_settlements`, then a primary key probe of the authorization for each unsettled use. It grows linearly with the uses the index has stored, about 0.5 ms per 1,000.

## Marketplace sales day rollups

On PostgreSQL 17.6, a temporary table held 200,000 executions on one network,
spaced five minutes apart. Selecting one UTC day returned 288 rows. With the
network and block primary key, PostgreSQL scanned 1,667 local buffers and
filtered out 199,712 rows. The index on network and the UTC day expression
reduced that read to six local buffers and three shared buffer hits. The index
occupied 1,458,176 bytes. This measures the day lookup that precedes rebuilding
its aggregates.

## Credit revocation sweep

A disposable PostgreSQL 18 table held 200,000 revocations across two chains,
including 4,000 pending or sent rows. After `ANALYZE`, the worker's hash-range
page of 20 used 2,015 local buffer accesses with the creation-time partial
index. It filtered and sorted 1,503 candidates. Adding the partial index on
`(chain_id, credit_hash)` reduced the page to 22 buffer accesses under both
custom and generic prepared plans. The upper-bound query went from 44 buffers
to three with a custom plan and from 2,015 to three with a generic plan.
The new index occupied 424 KiB. These synthetic plans measure read work and
index size. Production cardinalities and write costs remain unmeasured.

## Credit studio budget reads

A local PostgreSQL 17 database held the studio tables as `schemas/60_ops.sql`
defines them, with 200 studios, 800 operators and 200,000 budget entries over
365 UTC days (one deposit in ten, the rest grants naming a ledger row). Each
figure is one warm `EXPLAIN (ANALYZE, BUFFERS)` run after `ANALYZE`.

| Query | Plan | Work |
| --- | --- | --- |
| The day's new budget (the ceiling, under the deposits lock) | Bitmap scan of `studio_budget_entries_inflow_idx`, 55 rows | 39 buffers, 0.06 ms |
| A studio's balance or history total (1,000 entries) | Index-only scan of `studio_budget_entries_studio_idx` | 659 buffers before `VACUUM` (1,000 heap fetches), 16 after; 0.2 ms |
| A studio's history page of 50, newest first, with each grant's recipient | Backward scan of `studio_budget_entries_studio_idx`, incremental sort on the id tie-break, the ledger key per row | 250 buffers, 0.19 ms |
| An idempotency probe | `studio_budget_entries_idempotency_uidx` | 9 buffers, 0.03 ms |
| The studio list (every studio's figures) | Parallel sequential scan and aggregate of every entry | 3,840 buffers, 14 to 18 ms |

The studio and idempotency indexes occupied 13 MB each, the ledger index
4.9 MB and the inflow index 648 kB, beside a 30 MB table. The list reads every
entry, so its cost grows with the ledger; it is an operator route. Write
costs, production cardinalities and latency are unmeasured.

## Seasonal photo progress

A disposable PostgreSQL 18 fixture with 1,000,000 photo-goal receipts and
500,000 retained Camera events measured the wallet/season/week `photosTaken`
query with `EXPLAIN (ANALYZE, BUFFERS)` after `ANALYZE`. Returning two counted
photos used a parallel sequential scan in 26.199 ms. The partial index on
`(address, season_id, week_id, ordinal) WHERE outcome = 'counted'` selected an
index scan in 0.030 ms with five shared-buffer reads. Its measured size was
67 MB. Including `photo_id` increased it to 82 MB without improving this
sample's execution time (0.031 ms), so the index has no included columns.

The global oldest-unprocessed-event diagnostic took 182.756 ms with one
pending event and 173.302 ms with none. Replacing the aggregate with an
ordered limit still selected a hash anti-join and did not reliably reduce
the work. The worker samples this diagnostic separately from photo
processing, at most every five minutes, with a query deadline; diagnostic
failure does not roll back completed work or prevent that pass's processing.

These are single local samples with synthetic distributions and uncontrolled
cache state. They establish the selected access path and the cost of the
diagnostic in that fixture, not production latency, throughput, index write
cost or capacity.

## Seasonal room goal processing

A local PostgreSQL 17 temporary-table fixture held 200,100 room facts (101
pending) and 20,000 visits (101 with timers). After `ANALYZE`, `EXPLAIN (ANALYZE,
BUFFERS)` selected the partial pending index to take 100 facts (0.044 ms), the
session index to find a matching leave (0.025 ms), and the partial due index
to take 100 timers (0.032 ms). The pending and due indexes were 16 KiB each,
and the session index was 26 MiB. In a second fixture with 30,000 event and
30,000 deployment rows, the webhook venue query used the world index
(0.076 ms) or the deployment and coordinate indexes (0.173 ms). The partial
enrollment index returned 100 pending dates from 200,100 login rows in
0.035 ms. These synthetic queries measured local read paths. Production event
volume and write cost remain unmeasured.

## Social notification polling and oversized-event expiry

The explicit `rpc::tests::fanout::notification_and_spill_queries_use_bounded_index_paths`
PostgreSQL test uses its own temporary database and inserts 5,000 community rows,
with 1,250 tracked communities and 2,500 independently cased notification keys,
and 5,000 temporary payload rows with 10 expired entries inside a rolled-back
transaction. The statements run `EXPLAIN (ANALYZE, BUFFERS)` after `ANALYZE`.

The plan selects `community_voice_notifications_pkey` directly
for an ordered raw-key page: 0.027 ms execution, 64 returned rows and four
shared-buffer hits. The ordered expiry selection uses
`event_payloads_expiry_idx`: 0.014 ms execution, 10 rows and 13 shared-buffer hits
including row locks. Both statements cap returned work at 64 rows. The test checks
that these indexes remain usable. Polling cost follows tracked raw keys, which can
outnumber canonical communities; the fixture measures two keys per tracked room.

These small warm-cache plans establish access paths, not production throughput or
capacity for the 512 MiB payload admission bound. Production active-room counts,
large-event frequency, cold-cache behavior, index write cost and maximum-payload
memory/latency remain unmeasured.

## Social mutation burst fanout

The real-NATS tests run an owned broker and two links, with 1,000 updates for one
local subscription. A targeted block burst delivered all 1,000 updates in order,
without origin loopback duplication, through awaited publisher admission and the
synchronous target callback. The community test uses PostgreSQL membership reads,
a pool of eight connections, and 100 interleaved messages on a control subject.

With the 1,000-entry community queue and four concurrent deliveries, the fixture
delivers all 1,000 updates; the 100 control messages arrived in
24.757 ms. A 256-entry serial queue in the same fixture delivered 331 of 1,000
updates, with controls in 16.145 ms. This is one small warm-cache burst fixture,
not a sustained throughput, multi-community fairness or maximum-payload benchmark.
SQL concurrency is capped by the configured pool size; ingress beyond the queue
bound can drop transient events and increments the delivery-drop counter.

The targeted burst harness records readiness, submission, broker observer counts
and both subscription queue lengths. Within the full Social suite it reaches
readiness in 5.007 seconds, finishes submission at 5.021 seconds and observes
all 1,000 frames at both broker links and both queues by 5.027 seconds; community
updates and the 100 controls arrive in 28.482 milliseconds. These are single
samples without controlled system load. The harness has a 10-second delivery
deadline and exact count, ordering and duplicate
assertions; that deadline is not a protocol latency guarantee.

## Ordinary Social RPC writer

The source transport fixture executes the pinned TypeScript transport with a
controlled socket and virtual timers. Its 17 cases cover queue capacity,
backoff, drain callbacks, accepted-once handling, closure and explicit unsupported
configuration edges. A real socket test preserves an 8 MiB profile
URL in a unary response, then stops reading and observes transport retirement
after bounded retries of subsequent responses, in 1.06 seconds. These checks do not measure native uWS buffer behavior, kernel
capacity, sustained throughput or maximum-memory consumption. Accepted bytes are
charged through the existing writer's physical flush; pending-message storage
grows on demand up to the configured finite threshold.

## Private-call RPC UUID boundary

The private identifier replay samples 128 sequential SQLx executions of the bound
scalar `SELECT $1::text::uuid` on the existing test pool. On local PostgreSQL 18.6,
over loopback with a warm statement cache and concurrent builds, one sample
measured p50 133 microseconds, p95 848 microseconds and maximum 5,001
microseconds. These timings include pool acquisition and the query round trip.
The sample adds no application-table reads or row locks. Hardware details, p99,
sustained throughput and production-load latency are not recorded. The RPC
performs this extra query; the measurement does not claim source performance parity.

## Community ranking and compliance cache

A disposable PostgreSQL 18.6 database uses the schema and query text in
`services/catalyst/social/src/communities/ranking.rs` and `compliance.rs`,
including the cache expiry recheck. The fixture contains 100 communities, 100,000 memberships, 10,000 posts,
1,000 community places, 100,000 photos, 100,000 ended local event occurrences and
100,000 compliance results. These are single `EXPLAIN (ANALYZE, BUFFERS)` samples
from a developer machine during a concurrent build, with uncontrolled cache state.

| Statement | Fixture result | Execution time |
| --- | --- | ---: |
| Ranking facts for 100 communities | 100 rows | 100.389 ms |
| Empty pending-photo page, partial index | 0 of 100,000 | 0.045 ms |
| Same empty page, index scans disabled | 0 of 100,000 | 30.039 ms |
| Pending-photo page, partial index | 50 of 100,000 | 0.166 ms |
| Photo receipt and counter fanout | 100 communities | 11.098 ms |
| Unbounded ended local occurrence scan | capped at 100 of 100,000 | 538.459 ms |
| Fresh compliance result by primary key | 1 of 100,000 | 0.057 ms |
| Expired compliance deletion | capped at 1,000 of 100,000 | 85.488 ms |

The partial index avoids a full photo-history scan when no repair is due. Cache
reads use the primary key; bounded expiry selection uses the expiry index.
Ranking aggregates depend on membership data. The event collector
bounds source reads and recurrence expansion as measured below. Repeated latency
percentiles, production distributions,
concurrent writer throughput, cold-cache performance, hardware characterization,
receipt growth and replica lag remain unmeasured. These samples establish query
paths and bounded output sizes, without establishing production capacity.

## Bounded local event collection

A disposable PostgreSQL 18.6 comparison uses actual query text, 100,000 already
receipted ordinary events and then 100 additional schedules of 1,000 recurrence
positions each. Three warm `EXPLAIN (ANALYZE, BUFFERS, WAL)` executions measured:

| Work | Execution times |
| --- | --- |
| Whole-catalogue scan, ordinary history | 1,084.812 / 1,006.240 / 1,131.275 ms |
| 100-key page, ordinary history | 0.342 / 0.353 / 0.374 ms |
| Ordinary occurrence window | 0.881 / 0.479 / 1.055 ms |
| Whole-catalogue scan, history plus long schedules | 2,874.111 / 1,851.613 / 2,495.208 ms |
| 100-key page, long schedules | 3.243 / 3.316 / 3.241 ms |
| 10,000-position window, long schedules | 89.958 / 59.554 / 179.075 ms |

These compare bounded page work with whole-catalogue work, rather than claiming
that one page completes the catalogue. Materializing the bounded schedules and
parsed occurrence rows avoids repeated JSON extraction within the page. Receipt
checks use the existing primary key and attendance counts run only for new
candidates. It needs no schema or index. A 100-receipt/counter batch takes 17.623 ms
of SQL execution and 114.364 ms wall time, writing 79,611 WAL bytes. Cache state,
concurrent builds and per-query timings do not establish production throughput;
full-cycle latency also depends on the three-second pass budget, the 1,024-page
cap, the 100-new-receipt cap, recurrence lengths and the minute cadence.

The actual Rust worker, using an isolated full-schema database with
100,000 completed ordinary events and receipts, finished one cycle in two passes
and 5,550.080 ms of active work without receipt/counter writes, without sleeping
between passes. Adding the normal 60-second interval gives a derived
65.550-second cycle for this sample, rather than a measured production freshness
bound. The page timings above exclude these transaction and driver round trips.

## Pending photo repair scheduling

A disposable PostgreSQL 18.6 fixture with 100,000 pending
photos across 200 owners uses the actual storage adapter with an absent valid
content hash. This sample excludes the one-second row budget measured below.
The two age cohorts read 200,000 keys through 2,002 bounded pages and perform
100,000 storage probes. At 32 pages per pass with one shared three-second budget,
the complete dual sweep takes 63 passes and 30.155 seconds of active work: median
364 ms, p95 983 ms and maximum 1.651 seconds per pass. No pass times out; there
are no storage errors or false publications. Adding the
existing 60-second sleep between passes gives a derived first-sweep duration of
62 minutes 30.155 seconds; the minute sleeps are not part of the measured time.
Cold retries add an hour after completion of their sweep; the ten-minute age
split and retry policy are candidates rather than an accepted freshness target.

The pending index returns 100 keys in 0.136 ms at the start and 0.126 ms midway,
with eight and nine shared buffer hits. It uses no additional index. A separate 1,000
actual publications measure median 1.671 ms and p95 7.968 ms per transaction;
markers, receipts and counter increments each totaled 1,000. These warm local
samples exclude production storage/network latency, sustained incoming writes,
cold caches and deployment interruption. They show bounded work and its backlog
cost; they do not establish production throughput or a 60-second repair bound.

The one-second row-budget regression uses an actual held PostgreSQL row lock. A
healthy later photo publishes in 1,029.286 ms while the blocked row stays pending
and its lock stays held; PostgreSQL activity shows the blocked UPDATE ends before
unlock. The shared pass deadline also keeps its tail with a shorter 500 ms
budget. The repair-only SQL timeout's setup cost and physically stalled storage
are not measured separately.

## Shared social registry profile cache

A disposable PostgreSQL 18.6 database populates a temporary cache relation
with 100,000 synthetic rows and the canonical primary/expiry indexes. Single
`EXPLAIN (ANALYZE, BUFFERS)` samples during a concurrent build measured:

| Statement | Fixture result | Execution time |
| --- | --- | ---: |
| Fresh profile key set | Primary-key index scan | 5.919 ms |
| Bulk conflicting profile write | 1,000 keys | 9.200 ms |
| Expired selection and deletion | capped at 1,000 rows | 2.465 ms |

Expiry selection uses the expiry index and deletion used tuple identifiers. The
reader always excludes expired rows independently of this sweep. These samples
show the selected access paths and bounded cleanup output; they do not establish
production latency, a sustained 1,000-key-per-second reclamation rate or storage
capacity. Production key distributions, concurrent writers, repeated percentiles,
cold-cache costs and the existing source-cache cutover remain unmeasured.

## Referral recent-invitation read

A PostgreSQL 18.6 TEMP fixture holds 100,000 referral rows with the
`(referrer,status)` index. The post-insert query orders one referrer's history
by creation time and returns at most two rows. Single local
`EXPLAIN (ANALYZE, BUFFERS)` samples use a bitmap index/heap scan and top-N heapsort:
90 matching rows take 0.086 ms; a skewed referrer with 10,000 matching rows take
0.870 ms. These are query execution observations from a developer machine during
a build. They do not include HTTP/Slack time, prove sustained throughput or bound
scan work as one referrer's history grows. No additional index is inferred from
these samples.

The community SNS replay executes 18 source broadcaster cases,
two SNS adapter result cases and twelve source event creators. The local target
uses its real membership SQL and the official AWS SDK with a local HTTP stub.
For a rename of 1,101 members, both sides fetch twelve membership pages,
create twelve recipient messages and make two PublishBatch requests (ten and
two entries). A 205-member deletion excludes its owner and emits three
recipient messages. Partial result IDs and full failed chunks are compared;
failed broadcasts do not undo HTTP ban or voice START. This establishes the
sampled audience, batching and request shapes. SNS service latency, retry timing,
concurrent membership mutation across pages and sustained throughput are not measured.

## Social HTTP body boundary

The body replay uses social-service-ea at
`b6b2cefefdf727b2ed47ddb887e77d226a41eea6`, Node 26.12.0 and its installed
`@dcl/http-server` 2.3.0. It compares 18 startup inputs and 44 HTTP cases: 39 with
a 64-byte cap and five multipart cases with a 2 MiB cap. The target uses real
Hyper, the actual community and RPC HTTP routes, the shared unread-body drain
and the outer trailing-slash normalizer. The replay compares status, complete
body and every application header; date and transport framing/hop headers are excluded. Declared oversize and consumed-stream overflow explicitly checked the
close header. A declared oversized request received its response without an
upload body. Another domain accepted 65 bytes behind the same outer layers.

The larger-cap fixture is valid native multipart with 1,050,055 wire bytes,
including a 1,024-byte thumbnail and an unused padding field. Declared, chunked
and header-only variants all reached the independent multipart 400. Thumbnail
limits are checked separately while the total stays below 1 MiB. This replay
does not measure RSS, concurrent upload capacity, throughput, or unread chunked
connection-close timing. The latter remains a separate source/target audit.

## Private voice pending and retained media

An owned PostgreSQL fixture contains 10,512 media calls and 21,024
participants, including 512 historical calls for one wallet. Each media
participant is past its initial-connection TTL; no pending calls remain.
The target INSERT statement is extracted from the Rust write path. Fifty
local starts per wallet measured BEGIN, explicit READ COMMITTED, sorted
participant advisory locks, INSERT and COMMIT; cleanup is excluded.

| Wallet history | Median start | Local p95 | Final INSERT plan execution |
| --- | ---: | ---: | ---: |
| One retained call | 0.419 ms | 0.663 ms | 0.026 ms |
| 512 retained calls | 1.798 ms | 2.367 ms | 1.755 ms |

Both plans use the nonunique caller/callee indexes. The small history uses the
participant primary key; the skewed case uses a hash anti-join against the
participant set. Repeated insert/delete cleanup left dead index entries during
the sample. Rust compilation runs concurrently and cache state is uncontrolled.
These samples establish the access paths and local command cost; they do not
compare source performance or establish production capacity, contention latency,
cold-cache behavior or a service-level bound. Explicit isolation adds one SQL
command to pending creation so waiting writers observe the prior winner even
under a role whose default isolation is REPEATABLE READ.

## Community voice read separation

A PostgreSQL 18.6 TEMP fixture holds 100,000 synthetic voice-presence
rows across 10,000 communities with the `(community_id,address)` primary
key. Single local `EXPLAIN (ANALYZE, BUFFERS)` samples during a concurrent build
measured an all-community status aggregation at 21.030 ms (100,000 rows
scanned), the existing comms bulk query for 50 community IDs at 0.999 ms (500 rows
through bitmap primary-key/heap scans), and the all-active-room query at
17.344 ms (100,000 rows scanned). Ordinary community pages use the bulk
query after core SQL; active filters require the all-room query.

These are individual query observations on a temporary relation with matching
columns and key, not production latency or a sustained-throughput measurement.
They exclude HTTP, profile enrichment and queueing, and do not establish cold
cache behavior, repeated percentiles or capacity under concurrent presence
writes. It needs no index or schema change.

## Community child deletion indexes

An owned PostgreSQL 18.6 scratch database holds 10,000 communities and 100,000
rows in each of `community_voice_notifications` and `community_ranking_events`,
with ten children per selected community. Five samples per operation use
`EXPLAIN (ANALYZE, BUFFERS, WAL, FORMAT JSON)` and rolled back each mutation.

| Operation | Without community-id indexes, median | With indexes, median |
| --- | ---: | ---: |
| Delete ten notification rows | 4.384 ms | 0.128 ms |
| Delete ten ranking receipts | 4.499 ms | 0.127 ms |
| Delete parent with both cascades | 10.142 ms | 1.603 ms |
| Insert 10,000 notification rows | 39.582 ms | 48.747 ms |
| Insert 10,000 ranking receipts | 47.042 ms | 86.380 ms |

Without the indexes, child deletion uses sequential scans discarding 99,990
rows; with them, bitmap scans selecting ten rows. Each index occupies 2,072,576 bytes.
The insertion medians increase by 23.2% and 83.6%, respectively. These warm,
synthetic samples establish the tradeoff for this fixture; they do not establish
production latency, sustained throughput or a service-level bound.

## Community mutation coordination

A PostgreSQL 18.6 synthetic fixture used eight workers, 2,000 operations per sample
and three warm samples. Each operation runs two independently committed SQL
statements. With no guard on one community, median/p95 are 0.182/0.331ms;
with its session advisory guard, 1.029/1.189ms; guards over eight communities
measured 0.269/0.427ms. These isolate SQL coordination cost and exclude HTTP
signatures, Rust/SQLx prepare costs and external awaits. They establish no
production capacity or service-level bound.


## Referral lifecycle step on shipped main

A disposable PostgreSQL 18.6 database holds a shipped-main-shaped
`social.referral_progress` with 1,000,000 rows (205 MB with its primary key),
a quarter of them `tier_granted`. Step `0021_social_referral_lifecycle` runs in one
transaction under `psql` timing on a developer machine during a concurrent build:

| Statement | Execution time |
| --- | ---: |
| Add `id` with `gen_random_uuid()` default (table rewrite) | 3,214.949 ms |
| Add the five other columns (constant defaults or nullable) | 0.867 ms total |
| Mark 250,000 granted rows | 5,436.449 ms |
| Build the unique `id` index | 494.525 ms |
| Step `0023` nullable `reward_tier` | 0.181 ms |

The table holds 301 MB afterwards. The rewrite and index build hold ACCESS
EXCLUSIVE on the table; the cutover already stops every writer. One warm sample
scales with row count and storage; it does not establish production duration.

## Referral canonical IP quota comparison

PostgreSQL 18.6 TEMP data holds 100,000 four-column referral
probe rows with the existing `(referrer,status)` index shape. Seven warm
`EXPLAIN (ANALYZE, BUFFERS)` samples after warmup compare text equality with
guarded inet equality including mapped IPv4 aliases. Median execution times:

| Matching referrer prefix | Text equality | Guarded inet equality | Local buffer hits, both |
| --- | --- | --- | --- |
| 10 rows | 0.004 ms | 0.006 ms | 3 |
| 1,000 rows | 0.053 ms | 0.183 ms | 16 |
| 10,000 rows | 0.520 ms | 1.819 ms | 135 |

Both comparisons use the same index access path and buffer counts; canonical
historical comparison adds conversion work within the selected prefix. This synthetic
probe does not measure full attribution writes, transaction contention,
providers, cold data, production distributions or a service-level bound.
No index or historical-row rewrite is inferred from these observations.

HTTP method labels cover nine standard methods in each source transport casing
(uppercase for ordinary HTTP, lowercase for uWS), plus `other`; WebSocket close
labels use a finite standard/source allowlist plus `other`. Per-protocol open
counts update under the existing socket-map mutex without scanning that map.
These are bounded label/state invariants, not measured throughput improvements.
The community coordination benchmark above excludes the bounded SQLx
acquisition setup and does not measure it.

## Snapshot inactive-entities count

The snapshot generator's port of upstream's inactive-entities check counts, at
each pass (every `SNAPSHOT_GENERATION_INTERVAL_HOURS`, default 6), the active
deployments of every window whose row was generated over four weeks earlier
(`content/src/snapshot_gen.rs` `has_inactive_entities`). On a settled node that
is nearly every window, the year windows included, so a pass counts close to
every active row of `content.deployments`.

Dataset: a synthetic `content.deployments` of 4,042,824 rows (2,730 MB heap)
on PostgreSQL 18.6, Apple M3 Pro, 18 GiB, `shared_buffers` 64 MB, during a
concurrent build. Active rows follow the 14 windows and `numberOfEntities` a
public upstream node listed on 2026-11-05 (1,470,117 active; 707,202 in one
month window, 396,161 in the newest year window), with 1.75 overwritten rows
per active row in each window, uniform `entity_timestamp` inside the window
and random physical order. Rows carry a three-link auth chain and no
metadata (about 675 heap bytes per row), so production rows are wider. 809 `local_entities`
rows, 270 tombstoned. The indexes on the measured columns were those of
`schemas/00_content.sql` (`deployments_entity_timestamp_entity_id_idx`,
`deployments_full_snapshots_ix`). Query: the count with the tombstone
anti-join. The table is `VACUUM ANALYZE`d. Execution times from
`EXPLAIN (ANALYZE, BUFFERS)`: the first run, then five more as
min / median / max.

| Window (active rows) | Existing indexes: plan, buffers | first; min / median / max | With `deployments_active_entity_timestamp_idx`: buffers | first; min / median / max |
| --- | --- | --- | --- | --- |
| year 2025-07 .. 2026-06 (396,161) | parallel seq scan, 349,370 | 7,399; 4,162 / 4,567 / 5,335 ms | index-only, 4,684 | 116; 48 / 51 / 62 ms |
| month 2026-08 .. 09 (707,202) | parallel seq scan, 349,370 | 4,279; 3,280 / 4,078 / 6,386 ms | index-only, 8,259 | 369; 103 / 133 / 148 ms |
| year 2020-01 .. 12 (16,162) | bitmap AND of both indexes, 45,277 | 4,019; 3,709 / 3,816 / 7,371 ms | index-only, 215 | 7.6; 3.2 / 4.0 / 5.4 ms |
| month 2026-06 .. 07 (2,941) | bitmap heap scan, 8,097 | 608; 13 / 20 / 26 ms | index-only, 64 | 2.1; 0.6 / 0.9 / 1.5 ms |

The existing indexes do not serve the count: `deleter_deployment` lives only in
the heap or in `deployments_full_snapshots_ix`, which has no `entity_timestamp`,
so each large window reads the whole heap (2.7 GB here) and a pass several
times that. The partial index `deployments_active_entity_timestamp_idx`
(`entity_timestamp` INCLUDE `entity_id` WHERE `deleter_deployment IS NULL`)
makes each count an index-only scan with no heap fetches after a vacuum. It
holds 133 MB for 1,470,117 active rows and built in 7.8 s.

Write cost, `EXPLAIN (ANALYZE, WAL)` in a rolled-back transaction on the same
table: inserting 10,000 active rows wrote 24,408,070 WAL bytes in 50,261
records with the index and 23,035,141 bytes in 42,820 records without it
(+6 %, about 137 bytes per row). Setting `deleter_deployment` on those rows
wrote 23,941,555 bytes with it and 23,893,327 without: the new row version
leaves the partial index. `catalyst schema migrate` builds the index in its
transaction (not concurrently), holding writes on `content.deployments` for
the build; DATABASE.md gives the concurrent build to run beforehand.

These are single warm-cache samples on synthetic data during other load. They
do not measure production row width, cold reads, the build time or lock wait
on the production table, or a whole pass's total.

## Snapshot outdated probe

The snapshot generator asks, once per saved window at every pass, whether a
window is outdated (`content/src/snapshot_gen.rs` `snapshot_is_outdated`). It
checks two things:
- **Leg 1:** an active deployment of the window landed after the window's
  generation.
- **Leg 2:** a scene this node tombstoned after the generation shares a pointer
  with a deployment of the window.

Leg 2 used to be one statement joining `content.local_entities` and its
deployment to the window on `&&`.
- **Why it was slow.** The planner drove it from the window.
  `content.local_entities` is near empty and has no statistics: autovacuum's
  analyze threshold of 50 rows plus 10 % is never reached. So the planner priced
  it at hundreds of rows, and an `EXISTS` with no recent tombstone cannot stop
  early.
- **The fix.** The tombstones' pointers are now read first and bound to the
  window probe as a `text[]` value. The probe is a `MATERIALIZED` CTE.

On the development deployment (PostgreSQL 18.6, 2026-12-07; `content.deployments`
1,228,060 rows in 294,640 pages; 19 saved windows; no local tombstone):

| | Before (one statement) | After |
| --- | --- | --- |
| `pg_stat_statements`, per call | mean 3,090 ms, max 56 s; 29,315 buffers, 19,285 disk reads (10,660 calls) | — |
| 28-day window, custom plan | 7,251 ms; leg 2 5,887 ms, 16,827 hit + 10,396 read, the window's 29,924 rows read | the tombstone read: 2 buffers, 0.07 ms; no `content.deployments` page |
| 336-day window, custom plan | leg 2 a sequential scan of the table; `EXPLAIN ANALYZE` cancelled at 15 s | the same 2 buffers |

The probe only runs with recent tombstones, and the development deployment had
none. So it was measured with stand-in arrays: the pointers of the latest
active scenes, and two pointers no deployment holds. `EXPLAIN (ANALYZE, BUFFERS)`,
warm:

| Window | Pointers | Plan | Buffers | Time |
| --- | --- | --- | --- | --- |
| 336 days | 1 (no deployment of the window holds it) | bitmap scan of `deployments_entity_pointers_index`, 102 rows of the pointer's history | 137 | 0.9 – 1.4 ms |
| 28 days | 1 (held) | the same, stopped at the first match | 60 | 0.8 ms |
| 336 days | 4 (held) | the same | 153 (4 read) | 4.7 ms |
| 28 days | 4 (held) | the same | 72 | 2.0 ms |
| 336 / 28 days | 2 that no deployment holds | the index alone | 62 / 62 | 1.1 – 1.8 ms |

Each GIN scan of `deployments_entity_pointers_index` also reads the index's
pending list.
- The list is bounded by `gin_pending_list_limit`, the 4 MB default here (no
  reloption on the index), so up to 512 pages per scan.
- The last row of the table above (62 pages for two absent pointers) is mostly
  that list on the day measured.
- The cost does not depend on the window.

With pointers, the probe reads the heap rows of every deployment that ever held
one, with no `deleter_deployment` filter, and applies the window afterwards.

For large arrays, only the plans were taken. Stand-ins of 502 pointers (one
scene) and 708 (20 scenes):
- A plain `EXISTS` is planned for its first row: a sequential scan of the table
  for the 336-day window, and the window's index scan with `&&` as a filter for
  the 28-day window.
- The `MATERIALIZED` CTE, planned for all its rows, gets a bitmap AND of the
  pointer index and the window's timestamp index: index pages, then the heap
  rows of the intersection.
- By the planner's estimate the probe stays within one window scan, the old
  statement's cost; that bound is not structural.

Test fixture (`tests/snapshot_generation.rs`
`outdated_tombstone_leg_reads_the_pointer_index_not_the_window`, Postgres.app
17.6, Apple M3 Pro):
- 21,000 deployments, scenes on one or two parcels, ANALYZEd, pending list
  flushed;
- windows of 2,000 and 20,000 rows;
- tombstoned scenes whose pointers no deployment of the window holds.

| Recent tombstones (pointers) | Probe, 2,000-row window | Probe, 20,000-row window | One statement, `local_entities` never analyzed: 2,000 / 20,000 | One statement, analyzed: 2,000 / 20,000 |
| --- | --- | --- | --- | --- |
| 0 | not run: the tombstone read takes 1 – 2 buffers | not run | 3 / 21,354 | 3 / 3 |
| 1 (1) | 4, pointer index | 4, pointer index | 10 / 21,700 | 10 / 10 |
| 3 (12) | 26, pointer index | 26, pointer index | 42 / 21,700 | 42 / 42 |

- Once `content.local_entities` is analyzed, the planner drives the old
  statement from the tombstones as well. The table on the development
  deployment never had statistics.
- With twelve pointers, a plain `EXISTS` probe takes a sequential scan of the
  fixture's table (345 buffers) for the 20,000-row window, where the CTE reads
  26.
- Under a generic plan the CTE is a bitmap AND of both indexes, 203 buffers.

These are single warm samples. They do not measure a pass's total, a cold
cache, or a node with many local tombstones.

## Item neighbours rebuild schedule

`item-neighbours` (`shop/src/market/neighbours.rs`) rebuilds
`shop.item_neighbors` whole. It reads the holdings of every published network
from `shop.nft`, computes the neighbours off the runtime, then deletes the
table and inserts it again in one transaction.

- **Before.** The first pass ran within 5 min of process start, then every
  `MARKETPLACE_NEIGHBOURS_INTERVAL_SECS` (6 h). The development deployment
  restarts several times a day, so nearly every deploy rebuilt the table while
  the new process served its first pages.
- **After.** The interval defaults to 24 h and is counted from the `built_at`
  of `shop.item_neighbors_meta`, not from process start. A pass rebuilds only
  when no build exists, the last one was made by another algorithm, it left
  out a network whose nft index has published since, or the interval has
  passed. Otherwise it waits until then, plus up to 5 min. A restart reads the
  meta row and the two nft cursors. A due pass that cannot rebuild (no
  published nft index yet, or another replica rebuilding) tries again after
  10 min. A build that left a network out, whether found at a restart or just
  made, is looked at again after at most 10 min, with no jitter. A network
  counts as published by its publish marker alone, on the chain the
  catalogue serves on that network (mainnet or testnet), as for the
  owned-items reads of the nft index, so one that is serving is not left out
  while its walk is ahead of its last fold. A pass that fails, a failed read
  of the cursors included, builds nothing and waits the interval, doubled for
  each failure in a row and capped at 6 h (6 h at the default).

One rebuild on the development deployment, as a `pg_stat_statements` delta over
a page-guard window (2026-12-07, 11:30:50–11:32:26Z, build d47b85608):

| Statement | Time | Buffers | Disk reads |
| --- | --- | --- | --- |
| Holdings read (`WITH held AS (… FROM shop.nft n …)`) | 49.4 s | 432,058 | 137,475 (about 1.1 GB) |
| `DELETE FROM shop.item_neighbors` | — | 417,711 | — |
| `INSERT INTO shop.item_neighbors`, 80 batches | — | 29,976 each | — |

## Wallet presence and world quota lookups

On 100,000 synthetic memberships per table,
selective and missing-wallet probes used 3–4 buffers instead of 1,024–1,137
under custom and generic plans. A wallet holding 10% of community rows still
selected a sequential scan with a custom plan. Each index occupied about
2.9 MiB after write probes; inserting 1,000 memberships added about 78 kB of
WAL per table. These are warm synthetic measurements, not production latency
or capacity claims.

On 100,000 synthetic identities,
the quota read used 103 buffers instead of 668, with both custom and generic
prepared plans; the index occupied 5.65 MiB after write probes. Retiring 1,000
new identities increased measured WAL from 221 kB to 332 kB. Production world
sizes, request rates and latency are unmeasured.

Building the two wallet indexes and the retired identity index on the synthetic tables took 64, 65 and 108 ms respectively.

## Weekly sales rankings

PostgreSQL 17.6, 200,000 published Polygon sales, one per minute, 5,000 buyers, 89 creators and 1,000 items. Half the sales were settled store mints. The seven-day window included 10,081 sales and 5,041 mints. Each comparison evicted the fixture's Shop relation buffers and verified zero resident OS pages for those files. Times are SQL execution from `EXPLAIN (ANALYZE, BUFFERS)`. The collector time sums the page query and its historical lookup. Shared hits and reads and temporary writes are PostgreSQL 8 KiB blocks.

| Five-row weekly page | Before | Window first | Shared hits before / after | Shared reads before / after | Temp writes before / after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Collectors by spend | 790 ms | 88 ms | 1,395,437 / 81,660 | 12,370 / 1,015 | 11,375 / 350 |
| Creators by earnings | 677 ms | 247 ms | 735,409 / 164,549 | 12,617 / 12,782 | 10,104 / 2,669 |

Collectors grouped 10,081 window purchases to rank buyers, then 200 historical sales for the five returned wallets. The prior distinct-relationship aggregate grouped 200,000 sales. Creators ranked 5,041 window mints and grouped 6,000 historical relationships for the five winners. The prior query grouped all 100,000 mints. Older creator evidence can still require reading the mint history.

Fresh loopback HTTP requests to `/v1/rankings/collectors/week?first=5` and `/v1/rankings/creators/week?first=5` returned five rows in 166 and 305 ms respectively. Each started with an empty application cache, a new connection pool and cold Shop relation data. The 10,081 qualifying sales were aligned to the route's current UTC week for this check.

At the 5,000-row cap every active wallet qualified on this fixture. Collectors took 772 ms (previously 796 ms). Creators took 792 ms (previously 729 ms) and returned all 89 creators. At five wallets the buyer index lookup took 17 ms. At 1,000 and 5,000 wallets a hashed membership lookup took 164 and 640 ms in a separate comparison, against 232 and 1,090 ms for indexed array lookups.

## Sales accounting day and order lookups

A PostgreSQL fixture contained 200,000 Polygon account-day rows across 365 UTC days and 250,000 NFT events with one successful order per 50 events. Each figure is one local `EXPLAIN (ANALYZE, BUFFERS)` run.

| Fold query | Primary key only | With the sales index |
| --- | --- | --- |
| Distinct wallets for two days | Sequential scan filtered 198,904 rows in 8.060 ms | The network and day index read 1,096 matching rows in 1.386 ms |
| First 96 successful orders in a 250,000-block window | Primary key scan filtered 4,704 events in 0.313 ms | The partial order index returned 96 rows in 0.108 ms |

These measurements cover the SQL lookups. Receipt RPC time and production replay throughput remain unmeasured.

## Catalogue listing legs on a restored mainnet-shaped fixture

Measured on 2026-12-02 with PostgreSQL 17.6 on Apple M5 Pro, 256 MiB shared
buffers, 12,432 items, 5,498,953 NFTs, 1,165,458 legacy orders and 157,686
public trades. The baseline was `69b7036e4`. The candidate used the same
base with the SQL and indexes from `91c6c8c4d` (test merge `d735ee679`).
Both used the same restored data and fixed read clock. The candidate tables
were analyzed after their initial drain. The stored legs and indexes occupied
164,126,720 bytes.

The ten routes returned the same ordered payloads and totals. The whole-fixture
multiset comparison covered all projected columns in both directions. It found
zero differences with 78,843 visible rows at the fixture clock and zero visible
rows after publication aged out. Adding a repeated payment and a different
payment to one visible trade added exactly two matching rows.

Each cold value is a single first read after a restart and verified eviction
of the database's filesystem pages. Each warm value is the immediate repeat.
Timings include SQL and local page assembly with a pinned MANA rate. The
measurement excludes HTTP, publication preflight and response caching. Buffers
are summed across the route's statements; one shared block is 8 KiB. The
[driver and route definitions](tooling/catalogue-verification/README.md)
describe how to reproduce the measurements.

### Cold reads

| Page | Baseline ms | Candidate ms | Baseline hits / reads | Candidate hits / reads | Total |
|---|---:|---:|---:|---:|---:|
| Unified newest | 10,159 | 2,275 | 3,240,427 / 32,982 | 937,165 / 13,415 | 53,879 |
| Unified most expensive | 11,455 | 2,716 | 3,240,427 / 32,982 | 937,165 / 13,415 | 53,879 |
| Unified epic, cheapest | 12,143 | 1,847 | 3,240,418 / 32,982 | 937,159 / 13,415 | 0 |
| Unified grouped wearables | 11,188 | 2,276 | 3,240,430 / 32,982 | 937,168 / 13,415 | 8,371 |
| Unified primary | 988 | 456 | 868,464 / 16,955 | 162,113 / 3,848 | 14,578 |
| Polygon NFTs | 19,847 | 7,798 | 14,023,739 / 41,983 | 4,583,133 / 19,771 | 69,712 |
| Ethereum NFTs | 8,708 | 7,432 | 5,706,121 / 31,893 | 1,245,285 / 11,440 | 0 |
| Polygon orders | 2,229 | 2,295 | 704,446 / 22,541 | 675,573 / 20,389 | 6,000 |
| Ethereum orders | 338 | 311 | 15,577 / 7,797 | 15,577 / 7,797 | 936 |
| Catalogue recently listed | 1,004 | 1,156 | 166,467 / 13,422 | 166,467 / 13,422 | 5,885 |

### Warm reads

| Page | Baseline ms | Candidate ms | Baseline hits / reads | Candidate hits / reads | Total |
|---|---:|---:|---:|---:|---:|
| Unified newest | 7,653 | 874 | 3,264,547 / 8,862 | 950,580 / 0 | 53,879 |
| Unified most expensive | 10,022 | 876 | 3,264,547 / 8,862 | 950,580 / 0 | 53,879 |
| Unified epic, cheapest | 6,946 | 910 | 3,264,538 / 8,862 | 950,574 / 0 | 0 |
| Unified grouped wearables | 9,233 | 1,217 | 3,264,550 / 8,862 | 950,583 / 0 | 8,371 |
| Unified primary | 577 | 225 | 885,419 / 0 | 165,961 / 0 | 14,578 |
| Polygon NFTs | 15,972 | 5,683 | 14,051,330 / 14,392 | 4,602,904 / 0 | 69,712 |
| Ethereum NFTs | 8,923 | 3,730 | 5,738,014 / 0 | 1,256,725 / 0 | 0 |
| Polygon orders | 675 | 664 | 726,987 / 0 | 695,962 / 0 | 6,000 |
| Ethereum orders | 42 | 92 | 23,374 / 0 | 23,374 / 0 | 936 |
| Catalogue recently listed | 278 | 265 | 179,889 / 0 | 179,889 / 0 | 5,885 |

Eight of ten cold reads finished within three seconds. Polygon and Ethereum NFT
reads took 7.80 and 7.43 seconds. The Polygon count and page each performed
69,712 token-index lookups. On the earlier `c38d19ce4` index layout the first
Polygon count after a rebuild reached the 300-second statement timeout. Under
the revised layout it used the reader key of network, contract, and token for
each lookup.

## Durable webhook receipts

Every serve samples the shared PostgreSQL budget after its independent webhook
cleanup pass, scheduled every five seconds after the preceding pass.
`comms_webhook_receipts` counts retained receipts and
`comms_webhook_reserved_bytes` reports accounted serialized reservations in bytes.
Both describe one database and are duplicated by replicas: do not sum replica
samples to estimate fleet use. Neither measures PostgreSQL table/index/WAL size
or process memory. `comms_webhook_budget_sample_ok` is one after a successful
sample and zero after a failed sample; failure retains the previous gauge values,
which must not be treated as a fresh observation.

`comms_webhook_compacted_receipts_total` and
`comms_webhook_compacted_bytes_total` count receipts and their accounted bytes
released by that process after committed cleanup. These process counters can be
summed across replicas. Cleanup cannot release pending obligations or durable
room, identity and ingress watermarks. Budget saturation rejects new receipts;
backoff does not free the space held by an unavailable required receiver.

## Category-filtered sales pages

PostgreSQL 17.6 held 307,988 synthetic sales (280,425 Polygon, 27,563 Ethereum) with 9,560 Ethereum v1 resales across 42 contracts. The 307,982 classified assets included 68,156 emotes, all on Polygon. The original shallow wearable query sorted 221,823 rows for 24. With 389 intervening transfers per v1 Issue, the original cold first-sale query took 15.415 s and read 227,577 PostgreSQL blocks. The fixture models the distribution and transfer history. Live data supplied the network totals.

The chronological early-stop alternative took 28.9 ms and 2,441 shared block reads for 24 wearables on the shallow fixture, and 381.9 ms and 5,586 reads for an empty Ethereum emote page on the deep fixture. With published keys, a real HTTP GET to the Shop router returned the following results. Each sample started a new server and HTTP client after stopping the isolated database, evicting its database files from the OS cache, checking zero resident pages, and restarting PostgreSQL with 128 MiB of shared buffers. Times include the connection, readiness checks, page, total, JSON encoding and reading the complete response over TCP loopback.

| `GET /shop-api/v1/sales?first=24` | HTTP | Rows | Total | Cold elapsed |
| --- | ---: | ---: | ---: | ---: |
| `category=wearable`, both networks | 200 | 24 | 5,000 | 65.9 ms |
| `category=emote&network=ETHEREUM` | 200 | 0 | 0 | 45.4 ms |
| `category=wearable`, both networks, independent restart | 200 | 24 | 5,000 | 52.4 ms |

On the same fixture, starting an absent buyer or contract filter from category keys hit the 10 s statement deadline. Starting from the ledger indexes returned zero rows and a zero total in 0.8–1.1 ms of SQL execution for the Polygon buyer, the buyer across both networks, and the Polygon contract. With one matching sale requested after skipping one, the buyer queries took 6.3–9.1 ms (seven matches) and the contract query took 19.5 ms (35 matches). Seller filters retain the wallet-evidence query for unresolved mediated bids. The absent Polygon seller took 2.83 s and the seller with eight matches took 1.72 s.

On the 307,988-execution fixture, PostgreSQL 17.6 reported 11.6–20.0 ms inside the category trigger for a 2,000-row `sale_asset.item_id` reassignment across three rolled-back updates. For 2,000 inserts the trigger took 8.5, 190.6 and 9.2 ms. Total statement times varied with cache and host load. Building the partial `sale_asset_category_contract` and `nft_event_sale_issue` indexes without `CONCURRENTLY` took 0.55 s and 1.54 s respectively on the local fixture. The DATABASE.md prebuild procedure keeps these builds outside the migration transaction on larger installations.

Separate cold `EXPLAIN (ANALYZE, BUFFERS)` runs of the standing query took 5.8 ms and 182 shared block reads for newest wearables, 0.7 ms and seven reads for Ethereum emotes, and 14.4 ms and 274 reads for price-ordered wearables. The wearable page read 24 keys per network before merging. The count consumed exactly 5,000 entries. After a historical rewrite the count needed 5,000 heap visibility checks. On an all-visible prefix the narrower count index used 31 buffer accesses and zero heap fetches, compared with 168 accesses using the time index for the same cap. On this fixture the height-count index used 12 MiB. The incrementally populated time and price indexes used 79 and 77 MiB respectively.

## Profile ownership reads (2026-12-06)

`POST /lambdas/profiles` checks each profile's wearables and emotes against `shop.nft` (`owned_items::TOKENS_V2_SQL` for collection-v2 items, `TOKENS_V1_SQL` for v1 ones). On the dev deployment (PostgreSQL 18.6, `pg_stat_statements` since 2026-10-19):

| Statement | queryid | calls | buffers/call | storage reads/call | mean | max |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| v2 | -1064037050050040829 | 25,465 | 771.8 | 129.7 | 238 ms | 45.8 s |
| v1 | -927136580443240724 | 18,420 | 1,327.4 | 330.2 | 111 ms | 24.5 s |

A real batch of 23 profiles and 172 v2 pairs took 2,436 buffers, 1,078 of them storage reads (813 ms), and 855 ms on its first run: each pair a `BitmapAnd` of `nft_item_idx` (about 559 entries per item) and `nft_owner_idx` (about 910 per owner), then a heap visit per row. A v1 batch of the dev deployment's holders (124 pairs, missing matches included) took 31,329 buffers and 218 ms: `shop.collections` has no index on `urn`, so the planner read each pair's collection by `nft_pkey` (about 6,203 tokens per pair) and filtered owner and `wearable_id`. The v1 statement collections-first (the shipped form) took 9,135 buffers there with the indexes of the time.

On a PostgreSQL 17.6 copy of `shop.nft` with the dev deployment's shape (5.4M tokens, owners power-law: p50 2, p99 44, max 161,813; heap 918 MB), with `nft_owner_items_idx` (812 MB, built in 16 to 24 s on an idle machine):

| Read | Before | After |
| --- | ---: | ---: |
| v2, 184 pairs | 3,586 buffers | 811 |
| v2, 92 pairs | | 438 (custom 444), index-only, 0 heap fetches |
| v1 collections-first, 121 pairs, largest holder 4,414 Ethereum tokens | 45,713 (the plain join) | 637 custom, 634 generic |
| A 30,614-token owner's inventory (`COPIES_SQL`), custom plan | 28,216, `nft_owner_idx` | 28,216, unchanged plan |
| The same, generic plan | 119,814 | 119,814, unchanged plan |
| `owner = $1 LIMIT` (the owner pages' shape) | `nft_owner_idx` | `nft_owner_idx` |

The copy's buffers not in shared buffers follow a build and `VACUUM ANALYZE`, so they show the shape of the work, not device-cold I/O. Without the predicate `transferred_block >= 0`, the same index made the planner probe it once per catalogue item for that owner's inventory: 67,377 buffers and 262 ms (custom), 123,038 (generic). With it, only the two profile statements can use the index.

## Explorer map marks

The map's build job reads Shop's marks every 5 s (`land_map::marks_sql`). On the dev deployment (PostgreSQL 18.6, 2026-12-05, shared buffers warm) the statement as built with the trade listing legs read (`TRADE_LISTING_LEGS_READS` on, the default in tests) read 8,590 buffers a poll in 47.5 ms: 6,350 for the open-trade digest, 814 for the count of live LAND and Estate orders, 814 for their newest order (a primary-key scan of all 14,190 and a sort), and 302 each for the count and the newest of the 12,467 names (two sequential scans). The same statement with the next expiry and the newest positions read by registry, run there before the two position indexes existed, read 7,782 buffers in 32.2 ms. Its next expiry was 7 buffers, an index-only seek of `nft_order_open_idx` per registry.

With the indexes, a PostgreSQL 17.6 copy at the same volumes (316,901 Polygon orders, 35,650 Ethereum orders of which 14,190 on the two registries, 12,467 names) read 20 buffers for the next expiry and the two positions together: one index-only seek per registry each, backward for the positions. `nft_order_position_idx`, partial on Ethereum, took 3,032 KiB, and `land_data_position_idx` 1,072 KiB. The poll is therefore the trade digest plus about 30 buffers.

The dev deployment runs with `TRADE_LISTING_LEGS_READS` unset, so its open-trade digest reads the trades live. In `pg_stat_statements` on 2026-12-06, the statement before the indexes averaged 78,781 buffers and 228 ms over 85,650 polls; with them, 74,540 buffers and 193 ms over 307. There, the next expiry and the two positions read 24 buffers together, all index-only seeks, and the live trade digest the remaining 74,500 or so. The same statement built with the legs read, run there, read 6,403 buffers.

Both indexes cover `updated_block` and `updated_log`, which a fold write changes whenever it applies a newer event, so with them such an update of either table is no longer a HOT update. A replay that writes the same position can still be HOT when its page has room. The dev deployment's table statistics on 2026-12-05, before the indexes, showed 551 updates of `shop.nft_order`, none of them HOT, and 13 of `shop.land_data`, 6 of them HOT, against 352,551 and 14,912 inserted rows.

### Continued passes

A pass that continues the last one's inputs (`read_land_since`, `land_market_since`) reads only what changed. On the dev deployment (PostgreSQL 18.6, 2026-12-05) the whole LAND read took 375,937 buffers and 2.5 s, and the whole estate read 21,833. For the continued read, the touched-token range of `authz_event` read 3 buffers when empty, 4 for an hour's 6 events and 9 for a day's 15. The estate documents in that range took 6. Reading again the 10 LAND tokens of that day took 124 buffers, and 5 estates took 55. On the dev deployment (2026-12-06), the orders past a position, as an open range, took the primary key and 813 buffers whatever they returned (0, 1 or 6 orders): `updated_block`'s statistics include Polygon's higher block numbers, so the range past an Ethereum block was estimated as most of the table. Closed at the newest order's block, the same read is one range of `nft_order_position_idx` per registry and took 6 buffers when empty, 10 for a month (4) and 21 for a year (15) as custom plans, and 7 for a day back (1 order) as a custom or a generic plan. The names, closed the same way, took 21 buffers for a day's 3 and 2,165 for a year's 507, mostly the log probe per name. Trades and rentals are read whole; on the dev deployment the trades read took 74,508 buffers for 141 trades, read live as the digest is.

### The rights' time (step 0132)

A process's first map pass reads every LAND right with its time. On the dev deployment (PostgreSQL 18.6, 2026-12-08) `LANDS_SQL` took 375,937 buffers: 370,392 of them were 92,598 primary-key probes of `land_authz.authz_event`, about 4 per LAND, for one `block_time` each. The plan puts a Memoize under the nested loop and gets no hit. It took 546 ms warm and 7.1 s at a deploy. Without the probes the same read took 5,530 buffers and 108 ms. The event join over all 99,133 rights, read alone, took 401,410 buffers and 5.0 s cold, 14,788 of them disk reads; warm, 507 ms.

Step 0132 stores each right's time with its position. The land-authz pass fills the rows written before it in batches. A PostgreSQL 17.6 copy shaped like the dev deployment's `token_right` (99,133 rows on 4,861 pages, 2,218 of them empty) measured the following, with the Account listing's capture on and shared buffers emptied first:

| Walk | Statements | Per batch | All |
| --- | ---: | --- | --- |
| every row to fill | 100: 99 of 1,000 keys, one of 133 | 87 ms p50, 136 ms p95, 161 ms max | 9.1 s of statements; Ethereum stayed clean |
| nothing to fill | 100 | 2.8 ms p50, 11 ms max | 0.34 s |

The capture then captured every update, one `token` key a row, so each batch's 1,000 stayed under the 4,096 bound. With the listing's value guard, a row whose read columns are unchanged captures nothing. After the fill the heap was 4,830 pages. On the dev deployment each batch also reads its events cold, up to 1,000 random reads, so the fill takes a few passes of 10 s at the 120 s interval.

### The names' time (step 0135)

A process's first map pass reads every name with its time. On the dev deployment (PostgreSQL 18.6, 2026-12-08) that read took 58,306 buffers: 49,869 of them were the 12,467 primary-key probes of `shop.nft_event`, about 4 per name, for one `block_time` each. It took 1,014 ms with 7,825 disk reads, and 2.86 s at a deploy. Step 0135 stores each name's time with its position, and the read takes the log only for a row whose stored time is not its position's.

The fill that stores the time of the rows written before the step runs once per index: at each lease acquisition, and after an attempt is cut short, after that index's first Ethereum fold. With nothing to fill it is one scan of the table. On the dev deployment its join, read alone and cold, took 50,170 buffers and 2.25 s, 7,441 of them disk reads; warm, 71 ms. A PostgreSQL 17.6 copy with the same 12,467 names and 2,012,467 `shop.nft_event` rows measured:

| Statement | Buffers | Time |
| --- | ---: | ---: |
| the fill, every row to fill (OS cache warm) | | 69–82 ms |
| the names read, every row filled | 555, a scan of the table; no probe ran | 2.2 ms |
| the fill, nothing to fill | a scan of the table: 1,158 on a copy repeated fills had grown to 1,158 pages | 7.5 ms |

The fill writes a new version of every row, and the table's pages are full, so the table grows from 302 pages to about 555, as it did on the copy. Until the fill has run, each row reads its log as before, so a deploy pays the old read at most once more.

On the dev deployment on 2026-12-09, with `shop.nft_event` at 8,530,473 rows on 302,914 pages and `shop.land_data` at 12,467 rows on 302 pages, the fill's join planned as a Nested Loop over `nft_event_pkey`, at a cost of about 59.5k to 59.8k. That was the plan of the equivalent SELECT, read before step 0135 ran, with every row qualifying and with the two-column `IS DISTINCT FROM`. A hash join's sequential scan of the log alone would cost at least 302.9k. After the first fill (read on 2026-12-10), every one of the 12,471 rows held its position's time. On the dev deployment the first fill left the table at 530 pages, close to the 555 projected above.

### The trades on the LAND offers (2026-12-06)

Before, on the dev deployment (PostgreSQL 18.6, `pg_stat_statements` at 11:40Z, `TRADE_LISTING_LEGS_READS` unset, no trades floor): the poll averaged 74,512 buffers and 195 ms over 6,883 calls, and the pass's live trades read 73,545 buffers and 202 ms over 3. The poll's statement without its trade digest read 32 buffers in 0.36 ms there.

When the LAND offers' gate passes (`land_listing::gate_sql`), the pass reads the served offers the map prices (`map_mana`) and the poll marks them with the generation and four minima (`land_listing::map_marks_sql`). Measured there on 136 v3 offers (227 rows, 10 pages) before `map_mana` and its indexes existed: the gate read 22 buffers, the four minima 38 together (a scan of the table each), and the offers read 559 with a `trade_assets` probe per offer, which `map_mana` replaces. In the same snapshot the live rows and the offers read agreed as multisets in every column: 136 and 136 with no floor, 69 and 69 at a floor at the median mirrored time.

On a PostgreSQL 17.6 copy of the table's DDL, with half as many legacy rows as v3 rows besides, about half the v3 offers unexpired:

| v3 offers, map-priced share | Offers read, no index | Indexed, custom plan (rows) | Indexed, generic plan | Four minima, no index | Indexed |
| --- | ---: | ---: | ---: | ---: | ---: |
| 136, 100% | 7 | 1 (0) | 9 | 28 | 4 |
| 10,000, 1% | 452 | 51 (50) | 101 | 1,808 | 7 |
| 100,000, 1% | 4,513 | 501 (500) | 1,001 | 18,052 | 7 |
| 100,000, 100% | 4,513 | 2,012 (50,000) | 3,534 | 18,052 | 11 |

With the partial indexes the read examines the map-priced offers only (the unexpired ones in a custom plan; those under the published verdict height in a generic one), and the poll's minima stay at a few pages whatever the table holds. So on the offers path the poll is the gate, the 32 other buffers and the minima, and the pass's trades read the gate and about one buffer per map-priced offer. When the gate fails, both read live as before, plus the gate.

## Polygon curation repair counts and rows

At a published collections height, the count and rowless queries each probed
16,791 historical receipts. Their top-level plans touched 89,574 and 73,139
shared buffers in 308 and 228 ms respectively. Filtering receipts first
still examined 89,048 collection events and checked the item histories of
1,610 receiptless rescues. Every one failed the eligibility rule. That rewrite
used 49,952 and 49,955 buffers for empty debt. Replaying only the collection
with the most add, rescue and approval events at that height (249) used 725
buffers and 2.02 ms in a generic plan, with 225 receipt probes.

An isolated PostgreSQL 17 fixture contained 48,000 adds, 17,800 rescues and
7,400 approvals across 800 collections. The status job's initial publication
checked all 23,600 eligible positions. The following measurements sum shared
hits and reads in warm generic plans. Removing one receipt made one collection
dirty and left one row to repair.

| Query | Published, empty | One dirty collection | Full replay, same dirty fixture |
| --- | ---: | ---: | ---: |
| Count and distinct unknown collections | 6 | 212 | 72,242 |
| Ordered rowless positions and original event payload | 11 | 213 | 72,242 |

Published empty reads touched no historical event or receipt. The dirty reads
probed 31 receipts in the affected collection. Immediately after inserting
and consuming the initial 23,600 receipt marks and 2,400 collection marks,
the empty reads touched 165 and 166 buffers. Marking all 800 collections
dirty cost 156,600 and 156,605 buffers to replay their histories separately.

A separate local database restart before each steady empty read gave 0.22 ms
execution for counts and 0.21 ms for repair rows, with 3 and 3 shared reads
respectively. The operating system retained its file cache. A first fill or chain
switch still incurs a full replay.

## Thirty-day creator standings

On an isolated PostgreSQL 17.6 instance the Shop router returned the same 30 ordered rows in **71.8 ms** with the signal-row tally on a coverage miss and **18.3 ms** with published standings. Each request started with a fresh application state, after a checkpoint and eviction of the database’s relation buffers. PostgreSQL used direct data I/O. The fixture reproduced the prices and creator distribution of 1,519 signals, with 6,145 approved items and synthetic contract and sale positions on Polygon.

The fallback also spent 15 buffers testing coverage. The two signal reads used 573 execution buffers in total and the roster used 251. The admitted standings page used two shared reads and the coverage check used eight hits and two reads. The unchanged admission and optional profile work is included in the router times. The Polygon build of both UTC windows took 21.1 ms on this fixture before the publisher counted the materialized input for its cap warning. A second publisher with the same inputs took 0.60 ms. The compact fixture selects a different signal plan from the larger read-only deployment sample, where signal and roster reads used 34,291 execution buffers.

Three matched bulk transactions on private clones measured the source triggers separately. Median time for inserting 1,519 executions was 25.3 ms without the standings witnesses and 26.1 ms with them. For the 1,519 accompanying assets it was 43.5 and 48.1 ms. Withdrawing approval on 6,145 items took 151.8 and 143.4 ms. Median WAL was 199 bytes higher for executions and the catalogue update and equal for assets. These short timings include statement triggers and exclude the subsequent publisher.

With the sale publication row locked on a local Polygon fixture of 50,306 executions, building both windows from the capped 50,000 signals took 240, 239 and 218 ms across three rolled-back trials. The current window had 62 contribution rows. Publishing again with identical inputs in the same transaction took 0.83, 0.90 and 0.65 ms. These timings include the publisher savepoint and exclude source-fold work and commit. The fixture used direct item IDs and warm local storage.

A separate local PostgreSQL 17.6 fixture measured the additional time each source lock was held, from acknowledgement of lock acquisition through acknowledgement of `COMMIT`. The sales transaction locked the four `chain_cursor` rows for its network in fold order. The catalogue transaction took the projection’s exclusive advisory lock. Each then ran the actual two-window publisher. The interval includes the savepoint and commit round trips. It excludes waiting to acquire the lock and the source fold’s own work.

| Network and held lock | Cold bootstrap | Warm bootstrap | Cold correction | Warm correction | Unchanged, cold / warm |
| --- | ---: | ---: | ---: | ---: | ---: |
| Ethereum sales cursors | 152.8 ms | 27.4 ms | 79.5 ms | 29.1 ms | 5.6 / 3.1 ms |
| Ethereum catalogue advisory | 49.7 ms | 28.8 ms | 39.6 ms | 8.6 ms | 6.4 / 4.0 ms |
| Polygon sales cursors | 337.0 ms | 367.7 ms | 256.6 ms | 220.5 ms | 1.9 / 1.2 ms |
| Polygon catalogue advisory | 303.1 ms | 302.8 ms | 278.2 ms | 206.0 ms | 3.7 / 0.6 ms |

Bootstrap started with empty standings. A correction changed one sale price or one item approval before publication. Each cold case followed a checkpoint and eviction of the database’s evictable shared buffers with direct data I/O enabled. Warm bootstrap and correction values are medians of three trials. Each remaining cell is one observation. The largest of the 40 intervals was 432.1 ms.

The fixture matched the sampled source cardinalities with 759,476 executions, 732,489 assets, 12,572 items, 6,230 collections and 73,506 entries in the Issue index. The active window had 1,517 Polygon signals from 1,485 executions and two Ethereum signals from 16 candidates. The fixture used synthetic history and Issue records, with the captured creator and price distribution for the direct-ID input. Other NFT events were omitted. The local item primary key was 1.25 MiB versus 15.43 MiB in the sampled deployment. These are isolated writer timings on local storage. Production contention and storage latency can extend the lock interval.

## Trending rail hydration by key (2026-12-06)

`/v3/catalog/trending?first=12&includeSocialEmotes=false&listingType=primary` on the development deployment (PostgreSQL 18.6), read-only. The route hydrates the items its 7-day sales signal names (`build_items_by_keys_sql`), then ranks them.

**Before, from `pg_stat_statements`** (20:11–20:35 UTC, the build with the key predicate in every branch): 9 calls at **21,533 buffers per call** (195 reads), 254 rows and a 204 ms mean. The route hydrated every signalled key, 463 of them.

**After: this build's statement, replayed.**
- It ran as the deployment reads it: live trades, listing legs off, the route's filters.
- It ran with the day's signal, in one `REPEATABLE READ` transaction.
- It was compared with the contract-scoped build on the same snapshot:

| Keys | This build | Contract-scoped build | Rows |
| --- | ---: | ---: | --- |
| 48, the one round `first=12` takes | **1,353** (22 reads), 32.7 ms first, 7.7 ms repeat | 20,646 (131 reads), 92.3 ms first, 36.1 ms repeat | 26 = 26, identical |
| 463, every signalled key | **6,068** (64 reads), 59.0 ms, 22.6 ms | 21,907, 83.6 ms, 80.7 ms | 253 = 253, identical |

- The rounds run on the day's signal and availability: `first=12`, 24 and 50 each take one round, of 48, 96 and 200 keys.
- The new statement's Query Identifier is -8185572014223130786.
- Unchanged: the signal's sales read, at 7,185 buffers for 396 rows.

## Creator directory and the feeds' creator profiles (2026-12-06)

The creator directory (`search::CREATOR_DIRECTORY_SQL`) on the development deployment (PostgreSQL 18.6), read-only.

**Before, from `pg_stat_statements`.** Three refreshes of 1,610 rows on 2026-12-06:

| Buffers | Reads | Time |
| ---: | ---: | ---: |
| 683,475 | 101,735 | 35.2 s |
| 686,808 | 86,263 | 19.5 s |
| 682,557 | 103,332 | 36.7 s |

A refresh ran after each process start, and again whenever a feed, the trending rail or a search found the 15-minute memo stale.

**Where it goes.** On the first 100 creators by address, the statement read 55,215 buffers (19,499 of them reads) in 4.36 s:
- 29,052 for the claimed-name probe;
- 24,610 for the NAMEs list;
- about 1,200 for the profiles;
- about 490 for the item counts.

Both NAME probes bitmap-scanned every NFT the creator holds; the sample's top holders hold 5,138, 3,445 and 2,299. The table holds 44,808 NAMEs, 7,432 of them held by creators. That is what `nft_named_owner_idx` indexes.

**The feeds' page seek** (`ranked_profiles.sql`), measured for 48 creators: 658 buffers (162 reads), 18 profiles.

**After.** The directory's two NAME probes read `nft_named_owner_idx` index-only (asserted in the plan test). The feeds and the trending rail start no directory read. The deployment's figures follow the deploy.

**The page seek once `nft_named_owner_idx` was valid (2026-12-07).** After that deploy, every feed, trending and top-creators page on the development deployment answered without inline profiles. The same unified page took 805–952 ms with the seek and 242–374 ms without it. The seek's label probe had become a pass over the whole NAME index per creator. On a synthetic fixture (5.5M NFTs, 300k NAMEs, 1,500 creators, 1.2M profile deployments), 7 runs each, the generic plan included:

| Page | NAME index | Label probe (before) | Owner probe (now) |
| --- | --- | ---: | ---: |
| 13 creators | valid | 3,757–4,203 ms | 2.0–2.5 ms |
| 60 creators | valid | 19,956–22,470 ms | 0.3–6.5 ms |
| 13 creators | not yet built | 0.1–11 ms | 89–164 ms |
| 60 creators | not yet built | 0.5–29 ms | 0.5–10 ms |

The 13 creators of the last rows hold about 3,700 NFTs each, which the owner probe reads until the index exists.

With the index valid, the probe reads only the creator's NAMEs, and the cost grows linearly with how many it holds. One creator of the 13-creator page held 200, 10,000 and 50,000 NAMEs in turn. Its profile name was unclaimed, so every one was read. The page took 2.5–3.0 ms, 12.3–13.3 ms and 46–50 ms, with the custom and the generic plan alike, 5 runs each.

**On the development deployment, after the fix (2026-12-07).** PostgreSQL 18.6. It holds 44,808 NAMEs. The most held by any creator with approved items is 3,114, and the next is 182. `EXPLAIN (ANALYZE, BUFFERS)` on real pages:

| Statement | Plan | Page | Buffers | Execution |
| --- | --- | --- | ---: | ---: |
| label probe (before) | custom | 3 creators | 211,815 | 3,486 ms |
| owner probe (now) | custom | 3 creators | 238 | 2.7 ms |
| owner probe (now) | generic | 3 creators | 213 | 2.5 ms |
| owner probe (now) | custom | 47 creators | 2,645 | 36.9 ms |
| owner probe (now) | generic | 47 creators | 2,645 | 35.2 ms |

The label probe's plan was a pass over the whole `nft_named_owner_idx` per creator, with no index condition. Each pass filtered out about 31,900 entries in 1.16 s, and its generic plan has the same shape. The owner probe looks each creator up with `Index Cond: (owner = x.address)`, at about 0.5 ms a probe. In its first 30 minutes the serve process counted every feed, trending and top-creators page as `answer="seek"`, and counted no seek failure. By `pg_stat_statements`, the statement averaged 19.6 ms over its first 50 calls (at most 119.6 ms).

**Series.** The serve process counts how each page's profiles were answered:
- `catalyst_shop_ranked_profiles_total{caller,answer}` counts one answer per nonempty page.
  - `caller` is `creators`, `unified` or `trending`.
  - `answer` is `directory`, `seek`, `kept` or `none`.
- `catalyst_shop_ranked_profile_seek_failures_total{caller,reason}` counts each seek that didn't answer, and the same call then counts as `kept` or `none`. `reason` is one of:
  - `reader_wait`: behind other pages for the node's single reader;
  - `pool`: no connection in time;
  - `query`: admission, the statement timeout or the query itself;
  - `sources_changed`, `unavailable` or `error`.

A feed that needs a reader of its own shows a high `reader_wait` share for its `caller`.

## LAND fold statistics (2026-12-07)

The land-authz fold ran `ANALYZE land_authz.authz_event` on every pass. It now analyzes only when it rebuilds (`folded_block` NULL), and plans each of its statements for its own bound (`plan_cache_mode = force_custom_plan`).

**Before, on the dev database.** PostgreSQL 18.6. `authz_event` held 498,165 rows in 16,925 heap pages (132 MB), so each ANALYZE read every page. Two `pg_stat_statements` snapshots, 11:05Z to 11:20Z with no deploy, showed the ANALYZE:
- ran 6 times, about every 2.6 minutes, at 409 ms mean;
- touched 17,294 buffers per call, 15,288 of them read from disk;
- read 91,727 of the 93,389 blocks read from disk in that window (98%).

Since its counters began it had run 17,133 times, at 1,512 ms mean, and read 132,039,899 blocks. The log had grown by 709 events in the previous 30 days.

**Incremental folds without the ANALYZE, on the dev database.** These used the statistics in place, read-only: the fold's statements in their SELECT forms, with `EXPLAIN (ANALYZE, BUFFERS)`. Each cell is buffers, then execution time:

| Events past `since` | Token leg | Account leg | Estate leg | Membership check |
| ---: | --- | --- | --- | --- |
| 0 (a pass with no new event) | 9, 0.29 ms | 3, 0.07 ms | 3, 0.10 ms | 3, 0.02 ms |
| 10 | 430, 35 ms | 16, 4.2 ms | 8, 0.1 ms | 8, 0.04 ms |
| 100 | 2,836, 139 ms | 89, 14 ms | 68, 8 ms | 6, 0.04 ms |
| 1,000 | 17,541, 413 ms | 1,132, 339 ms | 1,573, 89 ms | 24, 0.05 ms |
| 9,943 | 85,259 and 21,307 temp, 2,280 ms | 3,769, 17 ms | 13,045, 205 ms | 8,140, 30 ms |

Each leg reads its keys through `authz_event_token_idx`, `authz_event_ownership_idx` or `authz_event_account_idx`. It switches to hash joins only around 10,000 events. For a bound past the histogram, the planner reads the log's real maximum from `authz_event_pkey`: at 10 events it estimated 8 rows and found 8.

**Stale statistics.** These ran on a PostgreSQL 17.6 copy of the same four tables.
1. Remove the newest events: 25,000 in one run (the dev database's autoanalyze threshold, 50 + 5% of the rows) and 50,000 in another (the default 10%).
2. Analyze the log.
3. Insert the removed events back.
4. Run the fold statements as INSERTs, rolled back.

The token leg's buffers and execution time:

| Events past `since` | Analyzed 25,000 events ago | Analyzed 50,000 events ago | Analyzed just before |
| ---: | --- | --- | --- |
| 0 | 3, 0.07 ms | 3, 0.10 ms | 3, 0.04 ms |
| 10 | 586, 4.6 ms | 586, 1.1 ms | 591, 0.8 ms |
| 100 | 3,797, 19 ms | 3,830, 5.0 ms | 3,847, 3.3 ms |
| 1,000 | 21,575, 49 ms | 21,893, 31 ms | 21,800, 16 ms |
| 10,000 | 145,226, 307 ms | 146,806, 126 ms | 120,852 and 21,307 temp, 795 ms |

Up to 1,000 events, the plans were those of fresh statistics. At 10,000, stale statistics kept the index nested loops and fresh ones switched to hash joins.

**The rebuild still analyzes.** The copy also held the first 34,397 events of the log, never analyzed, and the token leg folded them from scratch.
- Before analyzing, it nested loops over a 1-row estimate and was cancelled at 120 s.
- After an 80 ms ANALYZE, it ran in 912 ms.

Over all 498,165 events with no statistics, the planner chose merge joins (5.4 s, against 5.1 s once analyzed).

**Generic plans.** On the dev database, the four statements were prepared in one session and each was run 11 times.
- The membership check (`EXISTS ... block_number > $1 AND kind IN ('add_land', 'remove_land')`) switched to its generic plan after five custom runs.
- The three legs stayed custom.

The generic plan scans the whole log. On the copy, with no estate event past the bound, it read 15,688 buffers in 40 ms, against 3 planned for its value.

**After, on the dev database.** Four `pg_stat_statements` snapshots after the deploy, from 13:56Z to 15:45Z (1 h 49 min). The window includes a later deploy of the service, which restarted it at 14:40:45Z:
- The ANALYZE ran 0 times and read nothing (17,202 calls at both ends). Before, it ran about 24 times an hour and read 15,288 blocks each time.
- `analyze_count` on `authz_event` stayed at 33,326, last at 13:54Z, before the window. `autoanalyze_count` stayed at 11.
- The token and account legs ran 56 times each, about one pass every 1.9 minutes. Each call touched 3 buffers, all cached.
- The membership check ran 56 times, 3 cached buffers a call.
- No pass rebuilt, before or after the 14:40:45Z restart: the restarted service went on from the published fold. With no rebuild in the window, none of the states that keep a rebuild unpublished (a `LAND_AUTHZ_STOP_BLOCK` hold, the head moving more than `HEAD_LAG_BLOCKS` during the pass, a missing full replay) could cost an ANALYZE. These counters do not show whether an incremental pass met one: such a pass keeps the previous publication and does not analyze.

## Items grid winners (2026-12-07)

`/v3/catalog/items` and `/v1/search`'s items section on the development deployment (PostgreSQL 18.6), read-only and warm. The catalogue held:
- 12,587 items (2,253 pages) over 6,298 collections (712 pages);
- 1,485 open item orders, the winners of 684 items.

**Method.**
- Each request's statements were rendered from the route's builders, in two forms:
  - today's, a lateral per item;
  - this build's: the winners, then the page and the total over them.
- Both forms ran on one `REPEATABLE READ` snapshot, at one clock and a rate of 0.1, and their outputs were compared byte for byte:
  - 40 of 40 statements identical;
  - 28 of 28 again with nested loops on and off.
- Today's figures come from `pg_stat_statements` around single route calls, or from the rendered statement under `EXPLAIN (ANALYZE, BUFFERS)`.

**The winners**, once per routed request: 24,186 buffers, 68–98 ms (69 ms typical).

**Pages and totals.** This build's figures leave out the winners. Buffers are shared hits; nothing was read from disk.

| Request | Today: page | Today: total | This build: page | This build: total |
| --- | ---: | ---: | ---: | ---: |
| wearables, cheapest | 17,872 ms, 2.18 M (the route answered 503) | 11 ms, 2,253 | 60–90 ms, 2,968 | 9.1 ms, 2,253 |
| upper body, cheapest | 4,116 ms, 615,414 | 7.0 ms, 2,253 | 30.5 ms, 2,965 | 7.2 ms, 2,253 |
| emotes, cheapest | 1,408 ms, 208,861 | 6.4 ms, 2,253 | 18.5 ms, 2,965 | 6.5 ms, 2,253 |
| wearables, not for sale | 37.1 ms, 3,774 | 17,261 ms, 2,159,409 | 50–88 ms, 2,965 | 29–51 ms, 2,965 |
| emotes, not for sale | 77 ms, 7,825 | 1,544 ms, 208,154 | 16.1 ms, 2,965 | 14.5 ms, 2,965 |
| wearables on sale, newest | 82.9 ms, 10,263 | 14,469 ms, 1,723,502 | 40–53 ms, 2,968 | 26.7 ms, 2,965 |
| credits 1–500, cheapest | 18,885 ms, 2,381,871 | 19,714 ms, 2,364,586 | 65.2 ms, 2,968 | 37.1 ms, 2,965 |
| credits from 10, newest | 118.7 ms, 8,617 | 19,004 ms, 2,364,586 | 48–122 ms, 2,968 | 33.2 ms, 2,965 |
| credits from 100,000, newest | 19,347 ms, 2,387,050 | not run | 44.4 ms, 2,965 | 32.5 ms, 2,965 |
| wearables, credits up to 200, most expensive | 17,456 ms, 2,175,405 | 17,456 ms, 2,159,409 | 52.5 ms, 2,968 | 33.8 ms, 2,965 |
| search "hat", relevance | 831 ms, 112,346 | 34.6 ms, 2,965 | 52.1 ms, 2,968 | 36.8 ms, 2,965 |
| `/v1/search` "hat" | 958.6 ms, 112,366 | none | 50.9 ms, 2,968 | none |
| one creator (869 items), cheapest | 1,992 ms, 217,626 | 0.8 ms, 281 | 12.0 ms, 999 | 0.9 ms, 281 |
| one creator, not for sale | 100.8 ms, 11,414 | 1,967 ms, 215,940 | 10.4 ms, 999 | 9.0 ms, 999 |

A total that doesn't read the order, as under the price sorts and the search, is today's statement, unchanged. Newest and name without an order filter keep today's page and total byte for byte. On this catalogue those were:
- all items, newest: 13.6 ms and 7.9 ms;
- wearables, newest: 15.0 ms and 8.8 ms;
- wearables, name: 78 ms and 8.9 ms.

**Nested loops.** With nested loops on, a page that walks the newest index to its LIMIT nests the winners, in the custom plan as in the generic one, and scans all 684 again for each item it walks:

| Page | Nested loops on | Off |
| --- | ---: | ---: |
| credits from 100,000, newest (34 rows) | 2,808 ms, 43,231 buffers, the winners scanned 11,897 times | 44.4 ms, 2,965 |
| credits from 10, newest | 108.9 ms, 700 buffers, 265 times | 48–122 ms, 2,968 |
| wearables on sale, newest | 45.4 ms, 541 buffers, 128 times | 40–53 ms, 2,968 |
| wearables, not for sale | 25.7 ms, 304 buffers, 70 times | 50–88 ms, 2,965 |

The cost on: every walked item times every winner. The cost off: one hash of the winners, one pass over each table. Every other routed statement hashes either way, with the same plan and buffers.

**Cold.** The winners' rows span 2,672 heap pages:

| Table | Pages |
| --- | ---: |
| trades | 698 |
| trade_assets | 524 |
| items | 470 |
| collections | 354 |
| trade_chain_state | 328 |
| trade_assets_erc20 | 254 |
| trade_assets_item | 44 |

Their index probes add about 2,080 leaf pages, at most 2,640. At this deployment's random-read cost (about 0.33 ms a page), that is 1.6–1.75 s if nothing is cached. It stays cached while the grouped on-sale reads verify the same trades on every grid and rail request. A page or a total adds two sequential scans, about 2,965 pages.

**When to revisit:** the winners pass 100,000 buffers (about 6,000 open item orders), or a page or a total takes more than 250 ms warm.

**After the deploy, in `pg_stat_statements`:**
- The winners' statement starts `WITH unified_trade_cursors` and selects `DISTINCT ON (lower(u.network)`.
- The routed pages and totals start `WITH item_trades AS (SELECT * FROM unnest(`, and get new query identifiers.

## My Items, not for sale (2026-12-07)

`/v1/nfts` with `owner` and `isOnSale=false` on the development deployment (PostgreSQL 18.6), read-only and warm, `first=48`. Owners by shape: a seller with 1,409 open legacy orders (1,429 tokens); a signer of 2,321 live v3 listings (5,713 signed trades, 1,656 tokens); a holder of 400 tokens; a holder of 8,219 tokens.

**Method.** Each statement was rendered from the route's builders in two forms: before (each candidate's v3 listing looked up in `unified_trades`) and with the owner's listings read once (`owner_v3`, the gate and the legacy lookup's fence). Both ran on one `REPEATABLE READ` snapshot at one clock, under `EXPLAIN (ANALYZE, BUFFERS)` with the custom plan and again with `force_generic_plan`. Seven shapes (wearables newest, name, recently sold and recently listed; emotes; no category; NAMEs) × four owners × page and total: 56 of 56 outputs identical.

The renders had the listing-legs reads on, the tests' default; the development deployment runs them off. After the deploy, the 1,409-order owner's page and total, matched to the deployment's own statements in `pg_stat_statements`, read 46.8 ms and 21,093 buffers and 35.2 ms and 15,608: the same as below within the legs CTEs' 20 buffers.

Wearables, newest (ms and shared buffers, custom plan; generic in brackets where it differs):

| Owner | Total before | Total after | Page before | Page after |
| --- | ---: | ---: | ---: | ---: |
| 1,409 legacy orders | 130 ms, 29 k (438) | 37 ms, 16 k | 137 ms, 35 k (393) | 48 ms, 21 k |
| 2,321 v3 listings | 791 ms, 113 k | 68 ms, 20 k | 785 ms, 117 k | 69 ms, 24 k |
| 400 tokens | 366 ms, 34 k | 12 ms, 4 k | 408 ms, 35 k | 15 ms, 6 k |
| 8,219 tokens | 368 ms, 122 k | 175 ms, 72 k | 73 ms, 5 k (373) | 68 ms, 5 k (243) |

**First load** (total and page), worst of the four owners per shape, over the six collection shapes: before 0.34–1.86 s, after 0.10–0.41 s (custom) and 0.17–0.44 s (generic). The NAMEs page of the v3 signer went from 4 ms to 6–13 ms (`owner_v3` reads its 5,713 signed trades through the signer index, 2 k buffers).

**Where the time goes now:** the owner's tokens and their own live listings. The 8,219-token holder's 170–245 ms is per-token item, collection and latest-sale work, not orders.

**On sale, owners of at most 1,000 tokens on Polygon** (`network=MATIC&isOnSale=true`, `first=24`). These are read from the owner's own tokens, each looking its listing up, so they take the same gate. Measured after the deploy with listing-legs reads off, as the development deployment runs them; the rendered statement equals the deployment's own in `pg_stat_statements`. Before and after on one snapshot per owner, six shapes (newest, cheapest and recently listed; wearables newest and cheapest; emotes newest), 12 of 12 identical. The five shapes other than emotes, ms and shared buffers:

| Owner | Before, custom | After, custom | Before, generic | After, generic |
| --- | ---: | ---: | ---: | ---: |
| 400 tokens, no listing | 997–1,045 ms, 284–285 k | 20–98 ms, 8.7–10.2 k | 1,013–1,070 ms | 20–64 ms |
| 923 tokens, 825 live listings | 989–1,142 ms, 401–436 k | 665–722 ms, 271–291 k | 964–1,019 ms | 657–762 ms |

Emotes, newest: 8.2 ms either way for the first owner, 82 ms and 36 k before and 59 ms and 28 k after for the second.

**Where the time goes:** most of the second owner's tokens are in `owner_v3`, so each still runs its own v3 lookup, about 64 `trade_assets_id_contract_key` probes and 300 buffers a token. The endpoint answered that owner's newest page in 0.89–1.19 s.

Owners of more than 1,000 tokens, and every on-sale read naming no network, read the listed tokens and are unchanged.

**Large owners' split pages** (more than 1,000 tokens, sorted by price or listing time, read in two parts). The listed part is the on-sale read, unchanged; the unlisted part goes through the gate. Owners of 5,138 (with 124 LAND parcels), 8,219, 95,158 and 143,870 tokens; before and after on one snapshot: 13 of 13 pages identical, including the parcels' cheapest page. Wearables unless noted, ms:

| Owner | Page | Before, custom | After, custom | Before, generic | After, generic |
| --- | --- | ---: | ---: | ---: | ---: |
| 5,138 tokens | recently listed | 357 | 371 | 385 | 351 |
| 5,138 tokens | cheapest | 355 | 542 | 370 | 354 |
| 5,138 tokens | LAND cheapest | 29 | 29 | 34 | 87 |
| 5,138 tokens | not for sale, recently listed | 49 | 61 | 62 | 42 |
| 8,219 tokens | recently listed | 388 | 388 | 337 | **779** |
| 8,219 tokens | cheapest | 405 | 405 | 339 | **540** |
| 8,219 tokens | not for sale, recently listed | 83 | 84 | 31 | **239** |
| 95,158 tokens | recently listed | 431 | 420 | 604 | 719 |
| 95,158 tokens | cheapest | 416 | 419 | 601 | 497 |
| 95,158 tokens | not for sale, recently listed | 182 | 227 | 294 | 191 |
| 143,870 tokens | recently listed | 390 | 366 | 808 | **1,615** |
| 143,870 tokens | cheapest | 409 | 365 | 798 | 601 |
| 143,870 tokens | not for sale, recently listed | 109 | 82 | 508 | 318 |

The custom plans match before and after (the 5,138-token owner's cheapest page, 355 against 542 ms, read the same 55,038 buffers as its 371 ms recently-listed twin: timing noise). The generic plans of the 8,219-token owner's split pages got slower (up to 0.8 s), and the 143,870-token owner's recently listed page doubled to 1.6 s on a run that read 11,700 blocks from disk; the 95,158-token owner's mostly improved.

**Known open: owners of about 95,000 and 144,000 tokens.** Both forms read every one of the owner's tokens (the legacy order probe, the item, collection and latest-sale joins: 25–90 µs a token), so neither is under 1 s. The route runs the total, then the page, each under the 10 s statement bound, and which plan a connection serves is the plan cache's choice (custom for a statement's first five runs, then generic if it estimates cheaper). Wearables, newest, warm:

| Owner | Before: total | Before: page | After, custom: total + page | After, generic: total + page | After, request |
| --- | ---: | ---: | ---: | ---: | ---: |
| 95,158 tokens | 15.5 s (cut at 10 s: 503) | 1.3 s | 9.8 s + 8.5 s | 2.8 s + 3.0 s | 5.8–18.3 s |
| 143,870 tokens | 19.1 s (cut at 10 s: 503) | 0.55 s | 4.0 s + 0.16 s | 2.8 s + 5.5 s | 3.0–9.5 s |

The request was a 503 for both before and answers after, but slowly: improved, not fixed. The 95,158-token owner's custom total, 9.8 s, is within 2% of the 10 s bound, so that request can still answer 503. The 143,870-token owner's recently listed page (split, above) went from 0.8 s to 1.6 s under the generic plan. Bounding these reads needs an owner-ordered walk of the owner's tokens that skips their listed keys, and a not-for-sale total counted by difference.

**After the deploy:** the not-for-sale pages and totals with an owner contain `owner_v3 AS MATERIALIZED (` and get new query identifiers. Bracket one owner per shape above, and an owner of about 95,000 and one of about 144,000 tokens, those two marked known open.

## My Items, All (2026-12-07)

`/v1/nfts` with `owner`, no `isOnSale` and no price filter: My Items' default view, sorted by mint, name or latest sale. Measured on the development deployment (PostgreSQL 18.6), read-only and warm, `first=48`, wearables unless noted. Owners by size; their tokens' ages differ.

**Method.** Each statement was rendered from the route's builders before and with the owner-first read. Both ran on one `REPEATABLE READ` snapshot per owner, with outputs compared: 69 of 69 identical, covering 11 owners × wearables and every category × newest and name, NAMEs (empty for 8 owners in both forms), and the latest-sale pages of 7 owners. Each was explained with the plan a request gets: before, custom for a statement's first five runs and then generic if it estimates cheaper; after, custom always, because the page is unnamed.

| Owner | Before, custom: newest / name / every category | Before, generic | After |
| --- | --- | ---: | ---: |
| 400 tokens | 11 / 9 / 9 ms | 9 ms | 11–17 ms |
| 2,062 tokens | 46 ms / **5.1 s** / 44 ms | 51–55 ms | 134–184 ms |
| 3,888 tokens | **14.3 s / 5.2 s / 6.5 s** | 120–145 ms | 178–320 ms |
| 4,449 tokens | **8.9 s / 7.4 s / over 20 s** | 103–106 ms | 140–158 ms |
| 8,219 tokens | **8.0 s / 19.8 s / over 20 s** | 154–175 ms | 207–215 ms |
| 9,496 tokens | **17.4 s / 5.3 s / 9.3 s** | 180–193 ms | 160–164 ms |
| 17,048 tokens | 0.6–3.1 s / **8.0 s to over 20 s** / 0.9 s | 321–325 ms | 195–222 ms |
| 18,900 tokens | 1.5–7.4 s / **14.2 s to over 20 s** / 2.9 s | 357–472 ms | 211–241 ms |
| 95,158 tokens | **10.0 s** / 0.3 s / 3.8 s | 1.85–1.96 s | 463–475 ms |
| 143,870 tokens | 247 / 95 / 82 ms | 2.9–3.0 s | 583–697 ms |

Before, the custom plan walked `nft_mint_order_idx` (or the name order) across a network's tokens filtered by owner. Its cost was set by the age of the owner's tokens, so past the 10 s statement bound the page answered 503. The generic plan read the owner's tokens with per-token probes.

Named, the owner-first page would take a generic plan from its sixth run: about 2.5 s for the 95,158-token owner and 3.8–4.6 s for the 143,870-token owner, against 0.46–0.70 s with each request's own plan. So it runs unnamed.

**Latest sale** (`sortBy=recently_sold`): before, 9–535 ms custom with no walk, but 1.9–3.5 s under the generic plan for the owners of 95,158 and 143,870 tokens. After: 11–609 ms.

**Totals** are unchanged: at most 310 ms for every owner but two. See known open, below.

**Buffers after:** 0.7 k–54 k per page (5.5 k and up for a collection page), mostly fixed scans of `shop.nft_last_sale` (3,848 pages) and `shop.items` (2,253 pages), plus the owner's heap blocks: 136–1,912 for owners up to 18,900 tokens, 6,470 and 13,449 for the two largest. Cold, the pages of owners up to about 19,000 tokens read at most about 8,000 blocks. The two largest won't be under 1 s cold.

**Known open:**
- **The 143,870-token owner:** total 1.9–2.7 s, plus page 0.6 s.
- **The 95,158-token owner:** total 166 ms custom, but 1.1 s under the generic plan.

A bounded read for them needs an owner-ordered index and a total that doesn't read each token.

**After the deploy:** the owner pages sorted by mint, name or latest sale contain `AND n.owner = $` followed by `OFFSET 0` in their `shop.nft` legs, and run unnamed, each request planned for its owner. Bracket "All" newest and name for an owner of about 400, 2,000, 10,000 and 100,000+ tokens. Report the first call after the deploy separately.

## Deleter queue drain (2026-12-07)

The rule of `deleter_deployment` and the queue are in
[DATABASE.md](DATABASE.md#the-deleter-queue).

**Before.** Every start ran the whole-table deleter pass in the sync bootstrap,
after the catch-up. The dev deployment's apis pod, 2026-12-07:
- the pass ran from 09:43:31Z to 09:44:29Z, 57,930 ms, and superseded 0 rows;
- its plan (EXPLAIN without ANALYZE) reads the whole table twice: an index
  scan over the 1.18M active rows, and a sequential scan of all 1,228,060 rows
  (2.3 GB) for the hash side of a join;
- it held the snapshot rows lock for the whole pass, while pages were already
  being served;
- steady-state sync and the snapshot generator waited for it.

**After.** No start runs a whole-table pass. The drain reads chunks of the
queue (at most 500 entries and 1,000 pointers) through the primary key and the
GIN pointer index.

Measured on dev, read-only, as EXPLAIN ANALYZE of the chain read, execution
ms custom / generic:

| Chunk | Keys | Chain read |
| --- | ---: | ---: |
| 500 recent profiles | 500 | 471–480 / 474–485 |
| Recent scenes up to the key cap | 996 | 625–629 / 623 |
| 500 recent superseded scenes | 1,010 | 688–697 / 755–779 |
| 500 recent active scenes (four chunks' worth of keys) | 3,999 | 2,549–2,662 / 2,611–2,679 |
| 50 largest scenes (ten chunks' worth) | 10,013 | 6,586–7,009 / 6,640–6,947 |

- Nearly all the time is the GIN scan of the chunk's pointers: about 0.55 ms
  a key for scenes and 0.8 for profiles.
- No plan reads `content.deployments` by a sequential scan.
- No set found a row to supersede, so each chunk was the read alone,
  without a lock.
- The read takes a pointer's rows of any status (the rule, DATABASE.md "The
  deleter queue"), from the oldest active row it found: that bound cut a
  profile chunk's window from 13,894 rows to 1,117.
- History per (type, pointer) on dev:
  - profiles: 1.02 rows on average, 806 at most;
  - scenes: 1.33 on average, 21 at p99, 84 at most.

**Catch-up.** The drain sleeps as long as each chunk took, so it works at
most half the wall time. The 60 s tick applies once the queue is empty.
- An ordinary day adds about 2,000 rows: 4 profile chunks, about 2 s of work.
- The 12-02 burst added 17,778 rows: about 36 chunks. At the worst
  cap-sized set's 0.78 s, that is about 28 s of work, under a minute at that
  pace.
- A node bootstrapping from empty queues every row it inserts active: about
  1.18M at dev's size, about 2,400 chunks. That is about 20 min of work and
  40 min at that pace.
- The one-time repair of a database's older rows walks the same number of
  chunks, starts 15 min after the drain loop starts, and runs after the queue
  in every pass.

The write side adds one queue insert per insert statement (a
statement-level trigger over the inserted rows) and one queue row per
inserted row. That is about 2,000 rows a day, deleted by the drain.

**Series** (`content/src/metrics.rs`, listed in
[sync metrics](services/catalyst/docs/metrics/sync.md)):
- `content_deleter_checked_total{source}`: queue rows (`queue`) and older
  rows (`older_rows`) whose chains a chunk read;
- `content_deleter_superseded_total{source}`: rows a chunk gave a deleter.
  Under `queue` that means a writer skipped the pointer locks (DATABASE.md,
  "The deleter queue"); under `older_rows`, a row the old whole-table pass
  left active;
- `content_deleter_pending_rows` and
  `content_deleter_pending_oldest_age_seconds`: the queue, as read by the
  process draining it before and after every pass, and once per tick during
  a pass that runs longer (the repair of older rows runs for about 45 minutes
  on dev, and before this the gauges kept their value from before the pass
  for all of it). They are `NaN` in a process that does not drain.

**Job progress** (`deleter-drain`):
- each chunk shows "queue: last chunk R rows, D dirty keys, E extra keys,
  S superseded, T ms";
- while the repair of older rows runs, the sync leader shows "repairing older
  rows: through id N, last chunk …";
- a process without a sync worker shows "skipped: a sync leader holds the
  sync lease", or "drained while no sync leader held the sync lease".

**Alert.** The queue's oldest entry is more than 10 minutes old, and no queue
chunk was read for 10 minutes. The age alone would fire while a bootstrapping
node works through its queue. Only `source="queue"` counts: the repair's
chunks run between queue chunks, so counting them would keep the alert silent
for a stuck queue during a repair. The alert is silent while no process
drains, because the gauges are `NaN` then: a leader that never finishes its
bootstrap (the sync status stays `Bootstrapping`), or a rollback to a binary
without the drain.

```yaml
- alert: ContentDeleterQueueStuck
  expr: |
    (content_deleter_pending_oldest_age_seconds{job="catalyst-serve"} > 600)
    unless on(instance)
    (sum by (instance) (increase(content_deleter_checked_total{job="catalyst-serve", source="queue"}[10m])) > 0)
  for: 10m
  labels: {severity: warning}
  annotations:
    summary: 'The deleter queue on {{ $labels.instance }} has an entry over 10 minutes old and no queue chunk was read for 10 minutes'
```

No deployment loads this rule yet: it is written here for whoever wires the
nodes' alerting.

**After the deploy, on dev:**
- The migrate log creates both triggers (`trigger created`) and reports how
  long their lock was held at the commit. No run fails on the trigger lock.
- The first sync flush and the first local deploy after the migration
  succeed: the triggers insert into `content.deleter_pending` as the writing
  role.
- The start's log no longer shows "Resolving deleter_deployment".
  "Bootstrap complete" follows the catch-up directly, about 58 s earlier than
  before measured from Phase 1.
- After the bootstrap, `content_deleter_checked_total{source="queue"}` rises,
  and `content_deleter_pending_rows` returns to near 0 within minutes.
- `content_deleter_superseded_total{source="queue"}` stays 0: every writer
  takes the pointer locks, so a non-zero value is a writer that skipped them.
  `source="older_rows"` is the deployed node's own count of rows the old
  whole-table pass left active; dev's 0 says nothing about another node.
- The repair of older rows (dev's marker is 2) starts no earlier than
  15 minutes after "Bootstrap complete":
  - `deleter_repair_v3_w0` appears then, not before;
  - the progress line advances, and `deleter_repair_version` becomes 3 at
    the end;
  - its superseded count is expected to be 0.
- In `pg_stat_statements`, the chain read and its apply plan no sequential
  scan on `content.deployments`, and the chain read's mean is under 0.8 s.
- The slow first calls after a deploy no longer line up with a whole-table
  pass.

**The gauges during a long pass (2026-12-08).** On dev, the deploy above ran
the repair of older rows as one pass of about 45 minutes (1.9M ids at
40–50k ids a minute). From its start, `content_deleter_pending_rows` read 7 and
`content_deleter_pending_oldest_age_seconds` 53.4, the values from before the
pass, while the table held 0: queue chunks still ran between the repair's,
but nothing exported the gauges until the pass ended. The alert's `unless`
counted the repair's chunks, so a stuck queue could not fire it either. Now
the pass exports the gauges once per tick and the alert counts queue chunks
only. The refresh shows only during a long pass. Dev's repair is done by the
time this deploys, so the check waits for production's first repair (or any
database whose marker is below 3), or a long catch-up pass, such as a node
bootstrapping from empty that drains its queue:
- the pending gauges change during the pass, with at most a tick, one chunk,
  its pause and the queue read between two exports, and follow
  `SELECT count(*) FROM content.deleter_pending`;
- during a repair, `content_deleter_pending_oldest_age_seconds` stays near 0
  while the queue drains between repair chunks.

## Items grid winners from the stored offers (2026-12-07)

`/v3/catalog/items`' winners read from `shop.item_offer` (W′) instead of the live item orders (W), on the development deployment (PostgreSQL 18.6), read-only and warm, rate 0.1, one `REPEATABLE READ` snapshot. Listing-legs reads were off, as the deployment runs: W's rendered text equals the deployment's own statement in `pg_stat_statements`, whose mean over 295 calls was 60.7 ms with the same 24,446 buffers. The store held 4,831 offers (298 pages), 685 of them item orders over 685 items; 2,324 of 12,594 items were sold out, and 8 of them had an open item order.

**Same winners.** W′ returned 685 rows; W returned 693. W less the 8 sold-out items' winners is W′, row for row.

| Statement | Time | Shared buffers |
| --- | ---: | ---: |
| W (live item orders), custom and generic plans | 59 ms | 24,446 |
| W′ (stored offers), custom plan | 7.3 ms | 3,028 |
| W′, generic plan | 7.6 ms | 3,028 |
| The live winners of a page's 100 sold-out keys, custom plan | 6.2 ms | 715 |
| The same, generic plan | 2.7 ms | 872 |
| The live winners of 1,000 sold-out keys, custom plan | 13.5 ms | 3,553 |
| The same, generic plan | 10.1 ms | 4,813 |
| The rows read again: the 8 sold-out keys with a live winner | 0.8 ms | 62 |
| For comparison, reading all 100 / 1,000 sold-out rows again | 18 / 161 ms | 700 / 7,000 |

The live winners of the sold-out keys plan in 7–9 ms. Their first run read 300 blocks from disk at 1,000 keys and took 188 ms.

**Cold.** The shared database can't be emptied, so these are bounds: distinct heap pages counted by `ctid`, index leaves bounded by the probes and the index's size, at the random-read cost measured for W (about 0.33 ms a page).
- **W′:** a scan of the 298-page store, plus one primary-key probe per item order into `shop.trade_assets` for its beneficiary: 160 distinct heap pages and at most 685 leaves of the 806-page index. That's about 0.3 s.
- **The live winners of the sold-out keys:** a scan of `shop.trade_assets_item` (46 pages), then the matching orders' trades, assets and collections:
  - 100 keys: at most about 340 pages, 0.11 s;
  - 1,000 keys: at most about 1,460 pages under the custom plan (0.48 s) and 1,070 under the generic plan (0.35 s).
- **The rows read again:** at most 62 pages here. Reading all 1,000 sold-out rows again would have added 644 + 466 heap pages and their leaves.
- **A request sent live** (`mana_price`, a gate clause) pays W. W reads the same tables as the cold bound in "Items grid winners (2026-12-07)", less `trade_chain_state`, which only the listing-legs reads use: about 1.5–1.75 s cold once the grouped reads no longer keep its pages cached.

**The gate** (`item_offer::gate`, 2026-12-08) runs first on every winners' read the switch serves. Its rendered statement ran read-only on the deployment, one `REPEATABLE READ` snapshot, with the live journals and with journals of real rows put in their place:

| Journals | Answer | Time | Shared buffers |
| --- | --- | ---: | ---: |
| Empty (the deployment's, at the time) | serve, no live key | 0.7–1.0 ms | 27 |
| One new item order (3 entries) | serve, 1 live key | 1.0–1.2 ms | 94 |
| 8 distinct entries (`GATE_BUDGET`), or 64 rows of them (`JOURNAL_SCAN`) | serve, 2 live keys | 1.1–1.5 ms | 168 |
| 65 rows | `over_journal` | 0.7–1.5 ms | 24 |

Planning takes about 4.5 ms under a custom plan and 0.08 ms under a generic one. Cold, at most its buffers' pages: about 55 ms at the budgets. Its budgets bound it, and every mapping arm reads by an index. A read it sends live pays it and then W: 1–1.5 ms on W's 60 ms warm, at most about 55 ms on W's 1.5–1.75 s cold.

**After the flip:** `catalyst_shop_item_winners_reads_total{path}` gives the share of winners' reads served by the offers. It counts the winners' reads that answered, as the grouped reads' counter does, so its denominator is only the requests whose winners' read answered. Bracket the grid's price sorts and not-for-sale pages, and report the latency of the requests that fell back.

## Sync start without the deployed-entity seed (2026-12-07)

Before, the process taking the `sync` lease read every deployed entity id into an in-memory filter before it built the orchestrator: 62 keyset pages of 20,000 ids on the development deployment (1.18M rows). A filter miss scheduled the record with no database probe; a hit was probed anyway. Now the filter and its seed are gone, and every record in scope is probed against `content.deployments`. Duplicate rows are still refused by `ON CONFLICT (entity_id) DO NOTHING` in the flush.

**Before** (`pg_stat_statements` on the development deployment, read-only):

- The seed page: 25,047 calls since 10-19, 584.5 ms and about 19 k buffers each, 13.6 M blocks read in total. About 36 s of database time per start, spent before the orchestrator existed. In one 6 h window: 744 calls (12 starts × 62 pages), 270 s, 443 k blocks read.
- The per-record probe (`is_entity_deployed`): 203,796 calls, 0.4 ms each. The batched probe (`deployed_entity_ids`): 12,664 calls, 762 ms each. Both ran only for the filter's hits: a record that missed ran no probe, and a snapshot batch whose records all missed ran no batched probe.
- A probe of an id the table does not hold, the only probe the filter saved: 0.04 ms and 4 buffers for one id; 6.6 ms for 1,000 ids in one batched probe.

**What a node now probes that it did not before:** one absent-key probe per new entity, the first time any peer offers it. On the development deployment that is the rows landing a day: 1,580–2,342 a day since 11-18.

- **Snapshot batches** run one batched probe per batch with a record in scope, including the batches whose records all used to miss the filter and ran none. Bootstrapping from empty, about 1.18 M absent-key probes in batches of about 1,000: about 1,200 more `deployed_entity_ids` calls, 1,200 × 6.6 ms ≈ 8 s across the whole bootstrap. On a running node a new snapshot window mostly lists entities that already arrived through pointer-changes, so its batches had hits before, and the added calls are few.
- **Pointer-changes** probe one record at a time, so a new entity now takes a pool connection for its probe. If none frees up within the pool's acquire timeout, the error ends that peer's stream, which reconnects and replays from its cursor: nothing is lost, and this path already probed every filter hit through the pool before. Bootstrapping, each peer replays from 20 min before the end of its newest snapshot window, a UTC day boundary in the development deployment's own snapshots: at 22:42Z on 12-07, 2,220 entities (2,106 profiles); in the worst two days since 11-18, 4,577. Each peer replays its own copy, and every copy after the first was already probed before.
- That window's ids a minute later (2,221), one probe statement each in a read-only server-side loop: 1,408 ms on the first pass, which read the index leaf pages cold, and 44–45 ms on later passes, whether the ids were absent or present. Each also costs one pooled round trip. As one batched probe, warm: 2,221 index lookups, 8,884 buffers, about 24 ms.

**`dcl_deployed_entities_bloom_filter_checks_total`** keeps its upstream name. `hit="false"` now means the table does not hold the entity at that timestamp; it used to also mean "not in the filter, not probed". For the same traffic the counts per label do not move, except for an entity another writer committed after the filter was filled: it counted `false` and now counts `true`.

**After the deploy:**

- The seed page statement (`SELECT entity_id FROM content.deployments WHERE entity_id > $1 ORDER BY entity_id LIMIT $2`) gets no new calls.
- The time from the leader's "Sync memory limits" log to "Sync orchestrator ready" drops from the seed's duration to milliseconds.
- `is_entity_deployed` calls grow by about the new entities offered.
- `deployed_entity_ids` calls grow by the snapshot batches whose records all used to miss the filter, at most one call per in-scope batch, each about one index descent per record. More calls than in-scope batches, or a mean per call well above that, is a regression.
- `dcl_deployments_stream_failure_count{remote_server}` counts every stream error and starts from 0 with each process, so compare its increase per day for each `remote_server`, over a window before the deploy and the same span after, never raw values. Each failure logs "Sync stream failed" with its error text, which tells a pool acquire timeout on the probe from other errors. That line is only in the serving process's log, not in /metrics, so the after-deploy check is read by whoever runs the post-deploy guard with access to that log; the series alone shows how many, not why. A rise from those timeouts would call for one bounded retry of the probe: on the acquire timeout only, with a bound on its wait, and a second failure still ending the stream.
- `BLOOM_FILTER_EXPECTED_ELEMENTS`, if an environment still sets it, is ignored.

## Snapshot pass at a restart (2026-12-07)

Before, the snapshot generator's schedule lived in one process's memory, so every new process (each deploy, each lease takeover) ran a full pass at its first tick. On the development deployment (19 saved windows, 1,181,129 entity lines), that pass ran for each window:

- leg 1 of the outdated probe: 228 calls and 129 s in one 6 h window with 12 starts; 323 calls at 574 ms each since 10-19 under the current query id. For the oldest-generation window (28 days), 397 ms and 2,886 buffers (956 read);
- the inactive-entities count, for windows generated over a month ago;
- a re-read and re-hash of every reused file: all 19, because a new process had verified none.

None of those passes found a late arrival: 0 in all 19 windows. A high-water mark (`max(local_timestamp)` against a generation) cannot answer instead, because rows land every hour; one combined read of every window cost 1.8 s and 70 k buffers, no real saving.

Now a pass that saw windows writes `snapshot_pass_completed_at` (DATABASE.md), and a new process whose last completed pass is under one interval old, with every saved window's file in the store, waits out the rest of the interval. What a start costs instead: one primary key read and one stat per saved window. A window marked outdated, a requested pass, a missing file or an aged mark still runs a pass at the first tick. A process reads the mark once, before its first pass: one that held the lease before and takes it back keeps its own schedule.

**After the deploy:**

- The deploy that ships this finds no mark: it passes at its start as before and writes the mark. The checks below are for the starts after it.
- Read `snapshot_pass_completed_at` before and after a deploy: the deploy does not change it, unless the interval ran out in between.
- The first tick logs "Snapshot pass deferred" with the seconds left. The job's progress line reads `pass N ok in X ms` at every tick, and carries a pass's detail (`W windows: R reused, G generated, P pruned`) only when a pass runs, at the interval.
- Leg-1 calls in `pg_stat_statements`: none from the deploy, then at most one per saved window and pass (19 windows when this was written, 20 on 2026-12-08), four passes a day at the default 6 h interval.

## Creator directory off the request path (2026-12-10)

The creator directory (`search::CREATOR_DIRECTORY_SQL`) feeds creator search and suggest. It is memoized for 15 minutes.

**Before.** The first search after each expiry, per catalogue source, waited for the whole statement. The database slow log of the development deployment (statements over 1 s) caught it 6 times between 2026-12-09 11:12 and 2026-12-10 09:34 UTC, at 2,155–2,509 ms.

**The statement today, on the development deployment.** PostgreSQL 18.6, read-only, `EXPLAIN (ANALYZE, BUFFERS)`, 1,612 creators.

| Statement | Buffers | Execution |
| --- | ---: | ---: |
| each use parses the metadata (before) | 29,430 | 282–284 ms |
| the first avatar parsed once (now) | 25,208 | 199–201 ms |

- **Where the time goes.** The NAME probes are cheap. `claimed` is one hashed pass over `nft_named_owner_idx` (44,822 entries, about 10–13 ms), and `names` is 1,612 index-only probes at about 12 µs each. The creators aggregate takes about 46 ms, and the pointer and deployment joins about 10 ms.
- **The rest is the profile metadata.** `content.deployments.entity_metadata` is `json`: 5.4 KB of text on average over these 789 profiles, 430 KB at most. Each `->` on it parses the document again, and the statement read it three times per row. The statement now takes the first avatar once, in a lateral subquery fenced with `OFFSET 0`.
- **Same rows.** Both statements, in one snapshot, gave the same 1,612 rows. Over the rows' text in address order, `md5` gives `b09767f224127b52ccbb493b07ea6771` for both.
- **The 2.2–2.5 s runs are not explained.** They are 7–9 times today's timing. One hypothesis is the profiles' metadata pages read cold from disk once the 15 minutes have passed. The duration series below will tell.

**Now.** A request answers from the kept directory (up to an hour old) once the memo expires, and starts one background refresh per key. Only a directory kept for an hour or none is read inline.

**Series.**
- `catalyst_shop_creator_directory_total{answer}` counts one answer per creator search or suggest that reached the directory. `answer` is one of:
  - `fresh`: the memo answered;
  - `kept`: the kept directory answered, and a refresh was started or already running;
  - `computed`: the request read it itself, or waited on the request that did.
- `catalyst_shop_creator_directory_refresh_seconds{outcome}` is the duration of each background refresh, from its start to its end; its `_count` counts the refreshes. `outcome` is one of:
  - `filled`: it filled its key;
  - `elsewhere`: its read had other catalogue sources, and it filed the directory under theirs;
  - `refused`: the catalogue gate refused a source of its read;
  - `failed`: its read could not be opened (a pool acquire, `BEGIN`, a failed or cut gate statement), or the statement failed;
  - `aborted`: it panicked or was cancelled.

  Every outcome but `filled` holds the key off for 60 s before another refresh starts.
- `dcl_read_requests_total{route="creator-directory refresh"}` counts the refreshes, and `dcl_read_statements_cancelled_total{route="creator-directory refresh",statement="search.creator_directory"}` the ones the 10 s statement bound cut. The refresh's scope has no deadline: each statement gets the whole 10 s, however long the pool or the gate took before it.

**What to read after the deploy.**
- Compare `computed` with `kept`. A healthy node shows `computed` once per key and process start, and again only after an hour with no search.
- Read `filled` durations against today's 200 ms. A slow tail there is the cost the users no longer wait for, and it tests the cold-pages hypothesis.
