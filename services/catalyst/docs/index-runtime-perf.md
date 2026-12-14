# Comparing indexer performance

Use this check after the [release correctness checks](indexer-release-checks.md).
It runs the existing loopback benchmarks in two trusted Shop test binaries
on one host. It never queries a public blockchain. The fixtures cover the
Committee writer and shared idle reads for MANA and Trade. A release that
changes another writer needs a representative fixture for that writer too.

## Run the comparison

Use Python 3.11 or newer on Linux or macOS. Use a quiet, disposable
PostgreSQL cluster with `pg_stat_statements` preloaded. The test role
needs permission to create scratch databases and install the extension.
Set `CATALYST_TEST_DATABASE_URL` in the environment for the duration of
the comparison. Each test creates and drops its own databases.

Before compiling, run this from the clean candidate checkout. Set
`BASELINE` to the full SHA of a trusted ancestor with all three benchmarks.

```sh
python3 tooling/index-runtime-perf.py --check-baseline-ref "$BASELINE"
```

The check compares the committed loopback provider, replay setup, SQL
counter, timing and supervisor benchmark code. The previous writer must
include both supervisor benchmarks introduced on the runtime branch.
A release predating them can still run the separate writer handoff check.
For a performance comparison with an older writer, first port the same
benchmark code to a trusted baseline without changing its runtime. Avoid
comparing results from different counting rules. The binary runner cannot
verify the source of externally supplied executables.

Build each revision from its own `services/catalyst` directory using the
same toolchain and profile. Keep the executables at distinct paths so
the second build cannot replace the first.

```sh
cargo test --locked --release -p catalyst-shop --lib --no-run
```

Use the executable path printed by Cargo for each build. From the repository
root, run the following with the two paths supplied in the environment.

```sh
python3 tooling/index-runtime-perf.py \
  --baseline "$OLD_SHOP_TEST" --candidate "$NEW_SHOP_TEST" \
  --rounds 3 > comparison.json
```

The runner alternates baseline-first and candidate-first rounds. Each
round runs all three benchmarks sequentially per build. The JSON report
includes binary SHA-256 digests, per-round summaries, medians across
rounds, percentage changes and a list of breached limits. Positive
`change_pct` means the measured quantity increased. A zero baseline
staying at zero reports 0%. A rise from zero reports `null` for the
undefined percentage and fails any configured cost limit.

- Exit 0 means all configured limits passed.
- Exit 1 reports a regression. Retain the JSON for diagnosis.
- Exit 2 means the comparison failed. Check the database prerequisites
  and run the named test directly with `--exact --ignored --nocapture`.
  A skipped test, changed fixture, missing sample, duplicate sample or
  benchmark timeout invalidates the run. Each test has a five-minute timeout.

## What the numbers mean

Each Committee advance processes 4,096 blocks in four windows. The dense case
has 1,024 logs and the empty case has none. Each advance has a matching idle
pass with no new blocks. The direct replay discards the first pass of each
workload and retains ten samples. The leased supervisor discards sixteen
passes per workload to fill the recovery history and retains forty.
Both check publication and event totals in Rust. The head-sharing benchmark
measures fifty paired idle passes.

| Metric | Measurement per round |
| --- | --- |
| `http_requests` | Median physical HTTP sends per Committee pass |
| `sql_calls` | Median SQL calls per pass from database-scoped statement statistics |
| `wal_bytes` | Median statement WAL bytes per pass from the same statistics |
| `p50_us`, `p95_us` | Median and nearest-rank p95 elapsed microseconds per pass, including loopback RPC |
| `blocks_per_s` | 4,096 divided by median advance duration in seconds |
| `startup_us` | Time to first supervisor admission per history, including lease acquisition |
| `post_fold_requests_per_pair` | Closing HTTP sends per MANA and Trade pair, excluding opening reads |
| `peak_rss_bytes` | Peak resident bytes of the benchmark test process including the fake provider, excluding PostgreSQL |

The supervisor uses a zero polling interval and measures from admission
through settlement and dispatch of the next attempt. Production time to
publication also depends on the polling interval and provider latency.
For an advance, multiply HTTP sends by 1,000 / 4,096 to estimate requests
per thousand blocks. For idle cost, multiply idle sends per pass by the
observed passes per hour. Provider billing requires separate usage data.

## Set limits

By default, any increase in the median Committee HTTP or SQL count fails
the comparison. All other metrics are reported. For a dedicated runner,
measure historical variation with repeated unchanged builds before selecting
additional limits. For example, append `--limit p95_us=15 --limit wal_bytes=5
--limit blocks_per_s=10` to allow at most a 15% p95 increase, a 5% WAL
increase and a 10% throughput drop. These are example tolerances. A metric
limit applies independently to each workload that produces it.

Use successive paired rounds for confirmation. Ten direct samples make
the direct p95 the maximum sample. Shared head timing depends on scheduling
and the one-millisecond wait. Background SQL activity and statistics eviction
can skew the database counters. Review these measurements alongside the
leased supervisor results before changing a production setting.

## Run in CI

Start [Catalyst index release checks](../../../.github/workflows/index-runtime-checks.yml)
on the candidate branch with the full commit SHA of a trusted ancestor.
The workflow verifies harness compatibility before installing dependencies,
builds the release pair once, runs the Committee version
handoff and twelve seeded recovery cases, then compares three alternating
rounds against a private PostgreSQL 18 instance. The workflow reserves 50,000
statement entries and resets cluster-wide statistics immediately before
the comparison. Only reset counters on a dedicated disposable cluster.
Download `comparison.json`
and `recovery.log` from the run. A missing report means the comparison
did not complete. Check the job log before interpreting results.
