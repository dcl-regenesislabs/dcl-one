# Testing a Catalyst indexer release

Use the [indexer handbook](../../../docs/adr/2026-12-12-catalyst-chain-indexers.md#maintaining-an-index)
for the failure cases specific to a writer. These checks answer three
different questions. Does each build recover on its own? Do both produce
the same reader answers? Can one resume from the other's durable state?

## Check each build independently

Run the following in a shell script from `services/catalyst` on each
revision. Use a disposable PostgreSQL cluster where the test role can
create databases. The Shop tests use a local fake chain. The guard catches
missing tests, ignored tests and database skips even when Cargo exits
successfully. If a test was renamed, locate its equivalent on that revision.

```sh
set -eu
: "${CATALYST_TEST_DATABASE_URL:?Set a disposable PostgreSQL URL}"
set -- polygon_committee_replay_matches_a_single_window \
       amoy_committee_replay_matches_a_single_window \
       invalid_window_evidence_never_advances_the_cursor \
       a_shared_window_extending_a_checkpoint_on_another_branch_recovers_each_alone \
       a_lost_lease_interrupts_a_blocked_fold_and_a_successor_takes_over \
       two_networks_walk_and_hand_over_between_processes \
       a_writer_that_lost_the_projection_cannot_record_withdraw_or_recover \
       a_failed_polygon_head_read_after_the_fold_publishes_nothing \
       a_backfill_lane_that_writes_rows_withdraws_the_publication \
       a_pass_that_admits_a_late_collection_holds_its_fold_and_the_next_publishes_it
log=$(mktemp)
trap 'rm -f "$log"' EXIT
cargo test --locked -p catalyst-shop --lib -- "$@" --test-threads=1 --nocapture >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
if grep -Fq 'skipping:' "$log"; then exit 1; fi
for name do
  grep -F "::$name ... " "$log" >/dev/null || exit 1
done
grep -F "test result: ok. $# passed; 0 failed; 0 ignored;" "$log" >/dev/null
```

These cases cover Committee replay on Polygon and Amoy, invalid ranges,
branch changes, lost leases, stale writers, failed publication and delayed
coverage. The two supervisors in the handoff test run the same build.
A pass here leaves compatibility between versions unproven.

## Run the shared recovery cases

From `services/catalyst`, run the following against the disposable cluster.

```sh
cargo test --locked -p catalyst-shop --lib market::index_tests::conformance:: -- --nocapture --test-threads=1
```

Expect four passing tests and twelve seed reports. Committee runs on
Polygon and Amoy. MANA runs on Ethereum and Polygon. Each case generates
a reproducible history and compares recovery with a fresh single-window
replay. Use the printed chain and seed to reproduce failures. The seeds are fixed.
When extending the set, retain any seed that exposes a regression. When adding an event projection,
implement `Fixture` in [conformance.rs](../shop/src/market/index_tests/conformance.rs)
with a log generator, stable rows and a consumer answer. Register a test
for each network and update the expected coverage. Include domain tests
for dependencies such as ownership or backfill that the shared cases
cannot represent.

## Compare results against a clean replay

Run the released and candidate builds on **separate disposable databases**
with the same network, deployment, start block, filters and deterministic
chain history. Keep a clean replay of the final branch as the reference.
For a changed projection, exercise both a normal pass and a restart with
work still pending. Include a matching event before the prior cursor
when widening a filter. Reusing the cursor is unsafe until the writer
has covered that history.

| Observation point | Required result |
| --- | --- |
| Empty or shortened range | The cursor reaches only the proven prefix and has the hash for that block. |
| Capture committed, fold interrupted | A reader sees the prior eligible publication or an unavailable answer according to its contract. It never sees an uncommitted grant. |
| Branch replacement | Recovery agrees with a clean replay of the replacement branch. Test a fork within retained checkpoints and one beyond them. |
| Repair or backfill complete | No required work disappeared. Compare event identities, derived rows and consumer answers at the same published height. |

Use the [cursor query](../../../docs/adr/2026-12-12-catalyst-chain-indexers.md#diagnosing-a-stalled-publication)
and a domain read in the same database snapshot. For Committee distinguish
unavailable membership from a published empty list. For NFT and Sales
compare ownership and the seller inferred from it. Compare freshness and
owner generations as invariants because timestamps and lease acquisitions
can differ across runs.

## Rehearse a handoff on one database

For Committee on Polygon and Amoy, run the automated rehearsal from
the repository root. Set `BASELINE` to a trusted previous commit and
`CATALYST_TEST_DATABASE_URL` to a disposable PostgreSQL cluster. Use a
clean checkout and a new output directory outside the checkout.

```sh
PAIR=$(mktemp -d)
python3 tooling/index-runtime-versions.py --baseline-ref "$BASELINE" --bin-dir "$PAIR"
```

The runner adds the same test fixture to a temporary baseline checkout
and builds both Shop test executables. Use `--debug` for a local smoke
test. Omit `--baseline-ref` to reuse that pair. Separate processes run the
baseline alone, candidate alone and baseline → candidate → baseline. The
mixed run preserves the database through both handoffs. It checks a
paused prefix, publication, fork withdrawal and recovery on the replacement
branch. The runner requires a compatible replay fixture and rejects changes
under `schemas/`. It does not exercise schema upgrades, live providers or
the deployed service entrypoint.

Use a separate staging exercise with two actual builds and **one disposable
database**. Stop the active writer before starting its successor. Follow
the [version-specific deployment rules](../../../docs/adr/2026-11-20-chain-index-cursor-ownership.md#decision)
for lease names, generation fences and checkpoint compatibility.

1. Start the released build. Record its chain ID, deployment, lease key,
   cursor and hash, publication, pending work and reader answer. Stop it
   after a committed prefix. Keep a snapshot for repeating the exercise.
2. Start the candidate against that history. Check the new owner, resume
   point and first published answer. Advance the fixture, interrupt a fold
   and restart. Confirm the next publication matches the clean replay.
3. Stop the candidate. Only if the previous build understands the updated
   schema, event encoding, coverage and checkpoints, start it against the
   candidate's state. Supply another block and verify it can advance and
   publish. Restoring the original snapshot would bypass this check.
4. Stop promotion on divergent hashes, missing work, stale writes or
   incorrect reader answers. Keep affected reads unavailable if evidence
   is uncertain. If rollback is incompatible, rehearse a forward repair or
   rebuild before deployment.

## Compare operating cost

Repeat matched idle, catch-up and steady traffic runs. Record physical RPC
sends per idle hour, sends and WAL bytes per committed block, blocks per
second, peak process memory and p95 time to publication. Set acceptable
limits before comparing runs. Track unavailable reads and publication age
alongside [publication lag](../../../METRICS.md). A writer that stops
publishing can stop emitting lag samples. A lower request count alone
cannot establish a performance improvement.
