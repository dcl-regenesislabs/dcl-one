# Catalyst alerts

The repository structure check runs every rule suite with Prometheus 3.5.0
when a rule file, its tests or the check's workflow changes. Each `*.rules.yml` file
requires a corresponding `*.test.yml` file in this directory. The commands
below run each suite locally.

## Index alerts

Every `catalyst index` process starts its lag monitor and binds
`127.0.0.1:5008` by default. Before deploying a second index process in the
same network namespace, set `INDEX_METRICS_BIND` to an available loopback
address for that instance. An occupied socket prevents startup. Scrape its `/metrics` endpoint every minute with
the Prometheus job name `catalyst-index`. Use a collector in the same
network namespace or a private scrape proxy. Keep each expected index
instance in target discovery across process restarts. When a target can
disappear with its collector, supply one independent recording rule on
the evaluating Prometheus per expected instance, with the scrape target's
`job`, `instance` and, when present, `cluster` labels.

```yaml
- record: catalyst_index_target_expected
  expr: vector(1)
  labels: {job: catalyst-index, instance: "<expected instance>"}
```

This deployment-owned inventory lets the missing-metrics rule identify a
removed instance while its peers still report.

Load `index.rules.yml` through Prometheus `rule_files`. Configure its
`alerting.alertmanagers` and add this child route under the deployment's
Alertmanager `route.routes`. Bind the receiver to the operators' channel
using the deployment's existing receiver credentials.

```yaml
- matchers: ['job="catalyst-index"', 'team="operators"']
  receiver: operators
```

The index worker checks the configured shop projections, LAND cursor and
mirrors every minute. Projections in the same process that use one RPC
endpoint share a head probe. The lag gauge measures the chain head minus the persisted last block.
The threshold includes the index's confirmation depth and publication
allowance. Rules use the most recent valid lag from the last four minutes, so a single
missed head probe preserves lag, stall and unpublished warning timers. A walk held at its configured stop block, or in quarantine, is
excluded from both. A stationary block alerts while an active walk exceeds
its lag threshold. A quarantine alerts even if the RPC is down. The published
fold has its own height and age. Readers require a publication within
30 minutes. A publication two hours old triggers the stale-publication
warning. A full walk that stays near the head for
30 minutes without a publication also alerts. The persisted full-history
or replay flag determines whether a cursor can publish. Mirror age
measures seconds since the last complete pass, using the freshness budget
of the mirror's readers.

`CatalystIndexSalesReceiptsDeferred` warns when the ten-minute rate of
deferred individual receipt retries stays positive for 15 minutes across a
cluster's workers on one network. The window spans the five-minute retry
interval. Workers expose zero before competing for the sales lease, so a
scraped standby's first deferral counts immediately. If the first scrape
comes after a deferral, the next increase starts the timer, typically one
retry interval later. A handover that leaves a full window without a visible
increase resets the timer. A single burst clears before the warning fires.
Check provider batch refusals, sales transaction duration and the oldest
unread receipt in `shop.sale_execution`. The counter includes work from rolled-back folds.

An unavailable height or age is `NaN`. A configured source with no row or
usable head, including an enabled index missing its RPC, sets
`catalyst_index_source_observed` to zero. LAND checks the configured
registry pair as well as the network. A failed database read leaves the
sampler's timestamp at the last successful read. Disabled
jobs have no expected series. The deployment owns target discovery, rule
loading and receiver configuration.

```sh
promtool check rules index.rules.yml
promtool test rules index.test.yml
```

## Read route alerts

Every `catalyst serve` process exposes `/metrics` on `SERVE_METRICS_BIND`,
`127.0.0.1:5006` by default. Scrape it every minute with the Prometheus job
name `catalyst-serve`, from a collector in the same network namespace or
through a private scrape proxy, as for the index. Keep the scrape target's
`job`, `instance` and, when present, `cluster` labels: every node reports the
loopback default as its `instance`, so `cluster` is what tells nodes of
different clusters apart, and the rules group by it. Load `reads.rules.yml`
through `rule_files` and add this child route beside the index one.

```yaml
- matchers: ['job="catalyst-serve"', 'team="operators"']
  receiver: operators
```

Every market read route (GET, HEAD, and the POSTs that only read) runs its
statements under a bound of the time the request has left, clamped between
100 ms and 10 s. `dcl_read_requests_total{route}` counts the read requests.
`dcl_read_statements_cancelled_total{route, statement, reason}` counts those
with at least one statement cancelled (SQLSTATE 57014: the bound ran out, or
a server-side cancel), or answered with another request's cut read
(`reason="shared"`: it waited on a cached read that request led, and that
read met a cut), once each, under the statement of the request's first cut,
which for a shared request is the cut its read met. A shared request
answered the bound's 503 too, so the ratio counts it;
`reason="statement_bound"` alone counts the requests whose own statement was
cut.
`CatalystReadStatementsCut` warns when more than 5 % of a route's read
requests in 5 minutes were cut, with at least 20 read requests in those 5
minutes, and that condition holds for 5 minutes. The hold counts from the
first evaluation over the ratio, and that ratio already covers the 5 minutes
before it. Write POSTs are in neither count, so they neither
dilute the ratio nor lift the floor. The first cut of a route and statement
after a restart starts that series, and `increase` may not count it;
sustained cuts are all counted.

Without a scrape these rules alert nobody. Each cut request also logs one
warn line with the fixed message `read statement cancelled` and the fields
`route`, `statement`, `reason`, `elapsed_ms`, `bound_ms` and `request_id`.
A `shared` line has `shared_from`, the id of the request that led the read,
in place of `bound_ms`.
In Postgres, a read route's backends carry
`application_name = 'read <route template>'`.

```sh
promtool check rules reads.rules.yml
promtool test rules reads.test.yml
```
