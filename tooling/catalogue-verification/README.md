# Catalogue listing verification

The PostgreSQL tests in `shop/src/market/trade_listing_checks` compare the served
listing CTE with the expanded mainnet query from
`69b7036e4cdee04bf610cf64dbc718bc5b7f8dc7`. The two queries share a statement
snapshot. Both directions use `EXCEPT ALL` across the full projection. The
ordinary tests create isolated databases and run with the Shop suite.

## Whole restored catalogue

Use a private PostgreSQL 17 cluster and a dump taken through a read-only
connection. Restore and analyze the dump, then make two template copies before
adding the candidate schema. Leave the baseline copy at the original schema.
Name the candidate copy with the prefix `listing_verification`. Install the
candidate's Shop schema objects there. From the Catalyst workspace run

```sh
CATALOGUE_SCRATCH_DATABASE=listing_verification CATALOGUE_FIXTURE_URL="$candidate_url" \
  cargo test -p catalyst-shop --lib build_and_compare_catalogue_fixture -- --ignored --nocapture
```

This checks the fixed fixture clock (2026-11-27 16:00 UTC), drains both networks,
checks again, advances the clock by 31 minutes, then overlays two payment legs
in a transaction and rolls it back. Use a freshly restored candidate to test
the initial unbuilt state. Keep the fixture source outside the benchmark cluster.

## First read of each route

Build the Shop lib test executable at each revision with
`cargo test -p catalyst-shop --lib --no-run`. Apply the same test-only
`catalogue_fixture_page` adapter to the baseline: copy `fixture_routes.rs` and
the associated test module, visibility changes and test-only
`catalog::fixture_catalog_page` wrapper. Keep the baseline read SQL at the
pinned revision. Save the two binaries under different filenames.

On macOS compile the eviction helper with
`cc -O2 -Wall -Wextra -Werror evict_pages.c -o evict_pages`. Use a disposable
socket-only cluster with all relations in the default tablespace, JSON logging,
a single log file (disable rotation), `auto_explain` preloaded, and
`pg_buffercache` installed in both copies. Put PostgreSQL 17 on PATH.
Run the driver once for each binary. For the candidate pass
`--compare "$baseline_results"` as well.

```sh
python3 cold_routes.py --pgdata "$private_pgdata" --socket "$private_socket" \
  --binary "$shop_test_binary" --evict "$evict_binary" --database "$clone" \
  --out "$results" --warm
```

Each route gets a cluster restart and a file-by-file eviction while PostgreSQL
is stopped. The driver checks OS residency and Shop shared-buffer residency.
The first read and immediate warm repeat have separate result files. SQL plans
include buffers measured during the timed read itself. Ordered page payloads
and totals are kept separately from elapsed time for direct comparison.
Use `--route` to repeat one route. The fixed MANA rate is 0.3 USD. Timings
cover the route's page and count SQL and local result assembly. HTTP,
readiness preflights, external rate lookup, and response caches are outside
the timed interval.
