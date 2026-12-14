# Public-surface before/after proof

A change to what a public surface reads (the statistics stream and its readers, a shared index, a
route's inputs) is shown to leave that surface unchanged by running the base and the head of the
change on the same input and comparing real responses. `scripts/public-surface-diff.py` does
that on one machine; this page is the procedure around it.

## When a PR needs it

Any PR that changes an input of a public surface without meaning to change the surface, and any
PR that says "no routes, bus subjects or rendered output change":

- the statistics reader (`comms/src/stats/`), its subscription, or what feeds it;
- a view, index or cache that a route, `/about`, the presence archive or a metric reads;
- startup wiring in `src/serve_states.rs` or `src/serve_routes.rs` that builds the above;
- a refactor of a handler, a renderer or a bus payload type.

A PR that changes a surface on purpose runs it too: the table then shows the intended
difference, and only that.

## Pick the affected surfaces from the diff

The script lists the files that changed (`changed-files.txt` in the capture folder) and warns
when they touch something it does not drive. From the diff, name the readers of what changed and
follow each to its public output:

1. `rg` the changed type, function or field across `services/catalyst`; list each reader with its
   `file:line`.
2. Follow every reader to a route, a database row, a bus subject or a metric series.
3. Look the surface up in the table below. A surface the script drives needs no more work. One it
   does not drive needs its own proof in the same PR description (a test run, or a capture by
   hand with the same rows: status, headers, body digest).

| Surface | Driven by the script | Handler or source |
|---|---|---|
| Statistics routes at the root, under `/comms`, `/stats` and `/archipelago-ea-stats`: `parcels`, `peers`, `islands` (and by id), `hot-scenes`, `core-status`, `status`, `ping`, `stats/health` | yes: GET, HEAD, an `Origin` request, a CORS preflight | `comms/src/stats/http.rs` (`structural_route`, `dispatch`) |
| `/ws` without an upgrade, and an upgrade's response | yes | `comms/src/stats/http.rs` (`socket_alias`), `comms/src/archipelago/ws.rs` |
| `/about`, `/lambdas/explore/realms`, `/realm-provider-ea/*`: `usersCount`, `userCount`, parcels | yes | `content/src/about_comms.rs`, `explore/src/api/realm_provider.rs`, `comms/src/stats/mod.rs` (`CommsCore`) |
| `/presence/current*`, the presence archive tables | yes: the collector runs every 2 s | `src/presence/collector.rs`, `src/presence/sources.rs` |
| `/health`, `/live-data` | yes | `src/serve_routes.rs` |
| Subjects `serve` publishes on the bus | yes: the set of subjects, payloads not compared | `comms/src/gatekeeper/bus.rs` |
| Metric families | declared families from source, plus the `/metrics` scrape where the host allows it | `comms/src/metrics/declarations.rs` |
| Pulse server and client protocol, `/ws` signed session messages, gatekeeper and social RPC | no | needs its own proof |

## Command

From the repository root, with the build environment of the machine set (`CARGO_TARGET_DIR`,
`PROTOC` and the rest), a NATS server binary and Docker for the throwaway PostgreSQL:

```
ARCHIPELAGO_NATS_SERVER_BIN=<nats-server> \
python services/catalyst/scripts/public-surface-diff.py --head <head SHA> \
    [--base <base SHA>] [--expect-metrics <regex>] [--work <short dir>] [--out <dir>]
```

- `--base` defaults to the merge base of `origin/main` (`--base-ref`) and the head: what the PR
  would be applied onto.
- The script makes a detached worktree per revision under `--work` (keep the path short on
  Windows), builds `catalyst` in each (`cargo build -p catalyst --bin catalyst`; later runs
  reuse the binary stored for that SHA, `--rebuild` forces a build), starts `nats-server` and a
  PostgreSQL container (`postgres:18` on a tmpfs), applies the schema, and runs `catalyst serve`
  for the base, the head and the base a second time.
- `python -I services/catalyst/scripts/public_surface_diff_test.py` checks the offline parts (wire
  encoding, normalization) and needs nothing installed.
- It stays on the machine: every process binds `127.0.0.1`, and nothing connects to a deployed
  or shared environment.
- `--expect-metrics` is a regex the new metric family names must match; a family that does not
  match makes the row differ.
- The run needs about two minutes once the binaries exist; the first builds take as long as a
  catalyst build does.
- On Windows the script raises the stack reserve of its copy of the debug binary (a debug
  `catalyst serve` overflows the 1 MiB default), and the `/metrics` listener of a Windows build
  does not answer, so that row reads "not captured" and the declared-families row carries the
  metric proof. Run it on Linux or in CI for the scrape.

## The input

A producer thread plays Pulse on the bus (`archipelago.statistics.snapshots.v1`): one snapshot,
a members change, a peer change, then the same snapshot every second. It holds five peers in
two islands, eight Pulse sessions in a Genesis realm (`main`), two World realms (one with the
`.dcl.eth` suffix, one without), a custom realm, a session with no realm and one that is not
placed, and two scenes seeded in `content.deployments`. Both builds receive the same bytes. To
cover another case (a gap, a second producer, a stale stream) add it to the `Feeder` and to the
fixture lists at the top of the script.

## Normalization

Only volatile fields are replaced, and the run prints every one it used (also
`normalized-fields.txt` in the capture folder): the `date` header, listener ports in bodies,
the body fields in `VOLATILE_KEYS` (clock values and snapshot ids), `_INBOX.*` bus subjects.
Presence tables are compared as distinct rows without their ids and timestamps, because the
number of collector passes differs between runs.

A normalization that hides a real difference would be the failure of the method, so the base is
captured twice and the two captures must match after normalizing. If they do not, the script
names the surfaces and exits 1: add the field to the lists (and say so in the PR) or fix the
fixture.

## Reading the result

- The terminal and `table-compact.md` hold the table with route aliases that have equal digests
  joined into one row; `table.md` has one row per surface; `diff.txt` holds a unified diff of every
  surface that differs; `result.json` has the SHAs, the differing and noisy surfaces and the run
  time. The raw captures (status, headers, body, per surface and per side) are under the
  capture folder, `base/`, `head/` and `base2/`.
- "identical" in the table: status, headers and normalized body are byte for byte equal.
- A row that differs is a finding. Read `diff.txt`, decide whether the change is intended, and
  either fix it or mark the row intended with the reference that rules it (an ADR, or the PR's
  stated change). Do not widen the normalization to make a row pass.
- Exit status 1 means the base was not equal to itself; any other difference is in the table.
- Check the "Notes" the script prints for files it does not drive.

## The PR description table

Add one section titled "Public surface before/after" to the PR description with:

- the table, columns `Surface | Before (base SHA) | After (head SHA) | Same? | Notes`, each cell
  a short digest or excerpt (status, size, hash, the first bytes). Unchanged rows say
  "identical". An intended change says "intended" and cites its ruling or ADR. A surface the
  script does not drive gets a row with how it was checked;
- the base and head SHAs and the exact command;
- one line naming the normalized fields.

Paste `table-compact.md`. Use `table.md` when a row differs and the aliases need to be told
apart.

## Raw captures

Do not commit them. Attach the capture folder to the PR as a gist (secret, or public when it has
no private data: the captures hold only fixture wallets and local ports) or keep it as a
workflow artifact. Link it from the section.
