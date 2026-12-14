# Database migration from the TypeScript services

`migrate.py` copies rows from the Postgres databases of the Decentraland
TypeScript services into a `catalyst` database. It is one engine driven by one
manifest per source service under `sources/<name>/`: the engine owns batching,
checkpoints, dry runs and `--since`; each manifest owns its SQL mapping and a
`MAPPING.md` saying what is and is not carried over. One engine keeps resume,
dry-run and re-import behavior identical for every source; per-source scripts
would each re-implement them.

It reads from the sources (sessions are read-only) and writes only to the
target. It needs `psql` and libpq 16 or later (`sslrootcert=system`) and Python 3.11 or later
(`tomllib`), nothing else; `blobs --from-s3` also needs `boto3` (`blobs builder-server
--from-url` reads the same files without it).

Out of scope: the Catalyst content servers (`content.*` comes from peer sync;
their operator denylist file has its own import, below),
transactions-server (its relay history has no chain or contract, which
`economy.transactions` requires), chain-derived tables the node's indexers
rebuild, and rows the upstream mirrors fill. Each `MAPPING.md` names the
tables it leaves to the node. `blobs` copies the blobs of the sources it knows
(`worlds-content-server`, `camera-reel-service`, `shop-server` and `builder-server`), `blobs badges` the badge art into the node's
`BADGES_ASSETS_DIR`, and `blobs social-service-ea` the imported communities' thumbnails, and
`blobs events` the imported events' posters; the others need an external copy
that fills the same records.

Known limitations after a cutover: MANA-denominated credits stay spendable
on-chain until they expire but are in no node balance, and credits from Apple
in-app purchases cannot be clawed back by a later Apple refund
(`sources/credits-server/MAPPING.md`).

## Before a cutover run

- **Blobs first.** Rows that name stored files (builder item contents, camera
  reel photos, world scene entities, content files and thumbnails) need those
  files in the blob store. The blob copy records every object it stores as
  `(source, object_key, hash, size)` in `dcl_migration.blob_inventory`, and
  every object it could not store in `dcl_migration.blob_missing`; loads that
  need a blob stop the batch when it is in neither. `migrate.py blobs <source>`
  is that copy for the sources it supports (see `blobs` below). **Do not run
  the node's storage GC between `blobs` and `run`**: the copied blobs are
  unreferenced until `run` imports their rows, and the GC deletes unreferenced
  files older than an hour. A `run` of a source `blobs` covers ends by
  checking the store holds every blob its imported rows name, and fails when
  one is missing. `blobs worlds-content-server` also goes before `run places`
  (world images are rewritten to the copied thumbnails' CIDs).
- **Builder item files.** `migrate.py blobs builder-server --from-s3 BUCKET
  --item-files-dir "$STORAGE_ITEM_FILES_DIR"` copies the files and videos upstream
  items name from the bucket's `contents/` (or from the public URL that serves them,
  `--from-url BASE`, with no credentials) into the node's item-files tree, the
  tree the node reads them from: `STORAGE_ITEM_FILES_DIR` when the node sets it,
  else `<STORAGE_ROOT_FOLDER>/item-files` (`--to "$STORAGE_ROOT_FOLDER"`).
  Run it, its `--verify` and `run builder-server` with the node's `STORAGE_*`
  settings and mounts (`sources/builder-server/MAPPING.md`, "Blobs").
- **Shop outfit pictures.** Before importing outfits, `migrate.py blobs shop-server
  --to "$STORAGE_ROOT_FOLDER"` copies `outfit_thumbnails.bytes` directly from
  `SHOP_SERVER_DATABASE_URL` into the store and records each picture's CID and size.
  Then import only the outfit steps, without the treasury:

  ```sh
  python3 tooling/migration/migrate.py blobs shop-server --to "$STORAGE_ROOT_FOLDER"
  python3 tooling/migration/migrate.py run shop-server --step outfit_thumbnail --step outfit --storage-root "$STORAGE_ROOT_FOLDER"
  python3 tooling/migration/migrate.py blobs shop-server --verify --to "$STORAGE_ROOT_FOLDER"
  ```

  `TARGET_DATABASE_URL` names the initialized destination database. The copy reads
  upstream only, reads at most 16 pictures per query (at most 16 MiB of picture
  bytes before hex encoding), checks each SHA-256 and declared size, and stops
  on invalid bytes with the source key and declared and actual sizes. Each
  picture is capped at 1 MiB. Inventory writes follow each batch of durable files.
  Reruns scan source keys and sizes, hash the recorded local files, and fetch
  source bytes only for new, missing or corrupt pictures. `--refresh` forces a
  full source-byte recheck. Both paths renew the modification time of confirmed
  files without rewriting their bytes, restarting the GC's one-hour orphan grace.
  Local verification still reads all recorded pictures; measure the final pass
  against a representative dataset before scheduling cutover downtime.
  `--verify` needs only read access to an initialized target database and the
  store; it creates no tables and needs no source connection. It checks both the
  inventory and imported thumbnail rows for missing or corrupt files. Outfit
  imports check pictures before any import step and again after the run.
  Unsupported missing-object and worker options are rejected. Stop upstream
  writers for the final pass and keep storage GC
  off until the thumbnail records are loaded. No file, bucket or URL export is needed.
- **Badge processor.** Capture the node's deployment and client-event positions
  when the upstream badge processor stops, and seed the processor's cursors at
  that boundary before enabling it (`sources/badges/cutover_positions.sql`,
  `sources/badges/cutover.sql`; [Processor cutover](sources/badges/MAPPING.md#processor-cutover)).
- **Badge art.** The node serves `/badges/assets` from `BADGES_ASSETS_DIR`.
  No art is embedded. Without that setting, catalog links keep using the upstream CDN.
  An explicit `BADGES_PUBLIC_ASSET_BASE_URL` overrides both. Populate and verify the
  directory on every replica before switching the server and processor together.
  Badge grants persist the image URL in notification metadata. After
  `run badges`, `migrate.py blobs badges --to "$BADGES_ASSETS_DIR"` copies
  every texture the imported catalog's `assets` name from upstream's CDN (or
  `--from-dir`, a local copy laid out by path) into the node's badge art
  directory; `--verify` lists the ones it lacks (`sources/badges/MAPPING.md`).
  It writes with the node's upload rules: the directory must already exist,
  no link beneath it is followed, and a texture counts as copied only once
  its directory is synced and it reads back whole.
- **Community thumbnails.** After `run social-service-ea`, `migrate.py blobs social-service-ea
  --to "$STORAGE_ROOT_FOLDER"` reads each imported community's picture from upstream's CDN
  (`social/communities/<id>/raw-thumbnail.png` under `https://assets-cdn.decentraland.org/`, or
  `--from-url`, or `--from-dir` laid out by path) into the store and records it
  in `social.community_thumbnails`, as the node's own upload does. Communities upstream has no
  picture for keep none, and a thumbnail the node already holds stays. A re-run retries only the
  communities still without one (`sources/social-service-ea/MAPPING.md`).
- **Event posters.** After `run events`, `migrate.py blobs events --to "$STORAGE_ROOT_FOLDER"`
  reads each poster the node's events name (`/poster[-vertical]/<file>`) from upstream's bucket
  (`https://events-assets-099ac00.decentraland.org/`, or `--from-url`, or `--from-dir` laid out
  by path) into the store and indexes it in `explore.poster`. The node's poster read-through
  stops with `EVENTS_MIRROR_UPSTREAM`, so run it before events API traffic switches to the node,
  then `blobs events --verify` (`services/catalyst/docs/events.md`, "Cutover by import";
  `sources/events/MAPPING.md`).
- **Badge schema.** The badges steps need the badge catalog schema
  (publication columns, `criteria_steps`, the progress document,
  `social.presence_badges`) and stop without it.
- **Mirrors off.** Turn off the node's mirrors of a migrated service
  (`PLACES_MIRROR_UPSTREAM`, `EVENTS_MIRROR_UPSTREAM`,
  `COMMUNITIES_MIRROR_UPSTREAM`, `WORLDS_MIRROR_UPSTREAM`, ...) before its
  import, or the next mirror pass turns imported rows back into mirrored ones.
  The per-source `MAPPING.md` says which mirror applies. The events import is
  the exception: the mirror never overwrites the imported (local) rows, so it
  can stay on while the import repeats, and goes off at cutover
  (`services/catalyst/docs/events.md`, "Cutover by import").
- **Freeze writers and scheduled jobs before the authoritative snapshot.**
  Re-runs do not see upstream deletes (except the `whole` reconcile steps a
  manifest declares). Freezing only before `run --since last` does not remove
  rows deleted since an earlier import. Use an empty migration destination
  for the frozen snapshot, or reconcile deletions explicitly before activation.
  Keep target jobs and external side effects disabled until ownership transfers.
- **External state needs a separate handover.** These SQL imports do not copy
  referral Redis login-day state, live voice/streaming sessions or provider
  ownership. Export/reconcile that state or drain it before activation. Builder
  media need its documented external transfer; Camera uses the offline filename
  copy described in `sources/camera-reel-service/MAPPING.md`. Database
  rows alone are not a complete service migration.
- **Content denylist file.** An old content server also hides the ids listed
  in `<STORAGE_ROOT_FOLDER>/<DENYLIST_FILE_NAME>` on its host (`denylist.txt`
  by default); the node reads only `content.denylist`. Copy that file and
  import it, with `DATABASE_URL` set, before the node serves content:

  ```sh
  catalyst content import-denylist --file denylist.txt --added-by 0x<operator wallet>
  ```

  The old server matched those ids only as entity ids and content hashes,
  so only lines that are one (an IPFS CIDv0 `Qm...` or CIDv1 `ba...`) are
  imported. Any other line, a pointer such as `0,0` included, is skipped
  and counted in `skipped_not_a_hash`, with the first 50 line numbers in
  `skipped_not_a_hash_lines`. Each new id becomes a console row with that
  wallet as `added_by`, and a `content`/`denylist.add` audit row whose actor
  is `cli:<wallet>`, since the wallet is not a signed-in session. An id
  already listed is left alone, so a re-run imports nothing. A line that is
  not an id (not UTF-8, longer than 512 bytes, or holding whitespace or a
  control character, such as `id # note`, after the same trim as JS
  `String.prototype.trim`) imports nothing; the first 50 are named by number:
  fix the copy and run again. A file larger than 60 MB, or one that would
  take the table past 100,000 ids, imports nothing.

  Imported ids are public, as console entries are: the Registry
  `GET /denylist` lists every `content.denylist` row, with the importing
  wallet as its `created_by`. As a console entry does, an imported content
  hash also refuses a local deploy that references it.

  The command prints `lines`, `blank`, `comments`, `duplicates`,
  `skipped_not_a_hash`, `skipped_not_a_hash_lines`, `distinct`, `imported`
  and `already_present`, where `distinct` counts the file's distinct entity
  ids and hashes. Verify that `imported + already_present = distinct`, and
  that none of the ids the command reads from the file is missing from the
  table. `--print-ids` prints those ids, one a line, and writes nothing:

  ```sh
  catalyst content import-denylist --file denylist.txt --print-ids > denylist.ids
  wc -l < denylist.ids    # = distinct
  psql "$DATABASE_URL" -v ON_ERROR_STOP=1 \
    -c 'CREATE TEMP TABLE f (id text)' -c '\copy f FROM denylist.ids' \
    -c 'SELECT count(*) AS missing FROM f WHERE id NOT IN (SELECT id FROM content.denylist)'   # 0
  ```

  A running `serve` hides the new ids within about 65 seconds (its 60-second
  denylist reload, then up to 5 seconds while cached `/pointer-changes` and
  `/deployments` answers expire), a starting one at boot. The remote lists
  (`DENYLIST_URLS`) are not imported: the node fetches them itself.
- **Events moderators.** The events import brings no admins: the old
  service read them from its `ADMIN_ADDRESSES` setting. Seed
  `explore.moderators` from that value with `catalyst explore moderators-add`
  (`services/catalyst/docs/events.md`, "Events moderators"); the node's own
  `ADMIN_ADDRESSES` is the console's list, not this one.
- **Same secrets.** Values the upstream encrypted (world env variables) are
  copied as ciphertext; the node must run with the upstream key.

## Usage

```sh
export TARGET_DATABASE_URL=postgres://...      # the catalyst database
export PLACES_DATABASE_URL=postgres://...      # one variable per source, see `list`

python3 tooling/migration/migrate.py list                 # sources, steps, variables
python3 tooling/migration/migrate.py check places         # validate manifests and SQL, no writes
python3 tooling/migration/migrate.py run places --dry-run # load everything, then roll back
python3 tooling/migration/migrate.py run places           # migrate, resuming where it stopped
python3 tooling/migration/migrate.py run all              # excludes credits, shop and marketplace
python3 tooling/migration/migrate.py status               # checkpoints per step
python3 tooling/migration/migrate.py run places --since 2026-10-01T00:00:00Z
python3 tooling/migration/migrate.py run places --since last
python3 tooling/migration/migrate.py blobs worlds-content-server --from-dir DIR --to "$STORAGE_ROOT_FOLDER"
python3 tooling/migration/migrate.py blobs worlds-content-server --verify --to "$STORAGE_ROOT_FOLDER"
python3 tooling/migration/migrate.py blobs builder-server --from-s3 BUCKET --item-files-dir "$STORAGE_ITEM_FILES_DIR"
python3 tooling/migration/migrate.py blobs builder-server --from-url https://BUCKET-WEBSITE-HOST/contents --item-files-dir "$STORAGE_ITEM_FILES_DIR"
python3 tooling/migration/migrate.py blobs builder-server --verify --item-files-dir "$STORAGE_ITEM_FILES_DIR"
python3 tooling/migration/migrate.py blobs builder-server --from-s3 BUCKET --item-files-dir "$STORAGE_ITEM_FILES_DIR" --repair
python3 tooling/migration/migrate.py blobs badges --to "$BADGES_ASSETS_DIR"   # after `run badges`
python3 tooling/migration/migrate.py blobs events --to "$STORAGE_ROOT_FOLDER"  # after `run events`
python3 tooling/migration/migrate.py blobs worlds-content-server --from-dir DIR --content-dir "$STORAGE_CONTENT_DIR"
python3 tooling/migration/migrate.py worlds-limits whitelist.json --max-size-mb 100
python3 tooling/migration/migrate.py worlds-unban-quota-blocks --dry-run   # one-off, see the worlds MAPPING.md
```

`run all` excludes `credits-server`, `shop-server`, `marketplace-server` and
`marketplace-favorites-server` entirely for security reasons, including dry
runs and incremental imports. `--step` cannot opt them back into `all`.
`list`, `check` and `status` continue to include them. Explicitly naming a
source is reserved for its separately planned service handover.

The `builder-server` import's `collection` step also requires `FORUM_URL`,
the forum origin builder-server is deployed with; see
`sources/builder-server/MAPPING.md`. Run it while the node keeps creator
writes closed, as often as you need (each run catches up with what upstream
stamped since the last one; `--restart` reads everything again), then open
them. It writes only into a node whose builder rows are exactly what it left
there: each step refuses, before writing, a node
that holds a builder row the import didn't write or changed or deleted one
it did. Once writes are open, upstream is frozen for the node, the import
refuses, and edits made upstream later are not carried over. A run doesn't
carry upstream deletions or URN swaps: make the final sync a start-over
(`sources/builder-server/start_over.sql`, which refuses a node that took
builder writes and empties the builder tables, the import's ledger and its
checkpoints in one transaction) followed by a run, with no storage GC in
between; see MAPPING.md "Start over" and "Re-runs". `run builder-server --keep-node-rows`
imports into a node that took builder writes: the node keeps its own rows,
upstream wins where an upstream row shares an id or a key with one (the
node's row is deleted, refused when it has a publication, a validation
request, a curation, or a published or deployed item), and such a
node can no longer start over: its full pass is `--keep-node-rows --restart`;
see MAPPING.md "Keeping the node's rows". A plain rerun only catches up, so
the final cutover sync is always a full pass: a start-over and a run, or
`run builder-server --keep-node-rows --restart`.

A configured `worlds-content-server` import also requires
`--worlds-blocked-names blocked-names.json`: export its effective
`BLOCKED_WORLD_NAMES` configuration as a JSON array. For a nonempty list,
configure exact-name blocking on the target and pass its effective setting as
`--target-worlds-blocked-names target-blocked-names.json`. The import checks
that the target includes every source name after trimming and lowercasing.
Existing target blocks may also be present. Use the target's
`BLOCKED_WORLD_NAMES` setting because the global denylist matches names
differently.

When a target already hosts local World deployments or settings, pass their
names as a JSON array with `--worlds-preserve-target-names` on every Places or
Worlds run for that target, including fresh walks, resumed walks, and
`run all`. Keep the file with the target's Job configuration. Those Worlds
keep their settings, scenes, permission grants, and Places records. Once a
scoped Places or Worlds checkpoint exists, a run that can change these
records requires the option. Pass an explicit empty JSON array only when
the target should import every World.

Scoped Places checkpoints apply to their own walks. If the target only runs
Places with a scope, include Places in the same invocation on every Worlds
import. A Worlds-only invocation requires a completed unscoped Places run.

To refresh the communities connected to those Worlds, select the
`social-service-ea` steps `communities`, `community_bans`, `community_members`
and `community_places` and pass `--community-ids communities.json`. This
limits those steps and membership reconciliation to the community UUIDs in
the file. Each scoped run keeps its own checkpoints.

Import financial state only at the service handover, with upstream writers
stopped, in-flight operations settled and the replacement's money-moving
jobs disabled:

```sh
python3 tooling/migration/migrate.py run credits-server
python3 tooling/migration/migrate.py run shop-server --step treasury_ledger --step treasury_pending_refill
```

These explicit commands also accept `--dry-run`. Selecting a financial step
automatically includes its guard first; guards check outstanding operations,
but do not stop upstream writers. Explicit `run shop-server` includes its
financial steps as well as its other data, so it is a cutover command too.
It requires `--storage-root` or `STORAGE_ROOT_FOLDER` (or the node's
`--content-dir` / `STORAGE_CONTENT_DIR`) and checks pictures before any import
step commits and again at the end. A missing or corrupt picture at the first
check leaves the treasury untouched; a failure at the closing check does not
undo steps already committed. Treasury-only commands above need no blob store.

`blobs worlds-content-server` reads from the source database which objects its rows name,
copies each from upstream storage (`--from-dir`, or `--from-s3 BUCKET`) into
the node's store under `--to` (`<root>/contents/<sha1 shard>/<cid>`, staging
file then rename), after re-hashing the bytes against their key; it skips
objects already recorded and stored and those recorded missing (`--retry-missing`
retries them), and fails before recording anything missing when the source
looks wrong, so it is re-run before each `run --since last`. `--verify` lists the imported rows whose blobs the store
lacks; `run` of that source does the same check at its end (`--storage-root`
or `STORAGE_ROOT_FOLDER`). `worlds-limits` seeds `worlds.world_limit_overrides` from a copy of
the old worlds service's whitelist document. Both are described in
`sources/worlds-content-server/MAPPING.md`.

Every command that opens the node's content tree selects it the same way: the
blob copies and their `--verify`, Camera's publication check, the check at the
end of `run`, and the community thumbnail and event poster copies.
`--content-dir DIR`, else the `STORAGE_CONTENT_DIR` variable, names the tree
itself (`<dir>/<sha1 shard>/<cid>`). The directory must be absolute and
already exist: the copy creates only shard directories inside it, and a
missing directory stops the command instead of falling back to
`STORAGE_ROOT_FOLDER` or creating it. Without either, the tree is
`<root>/contents` under `--to` (`blobs`) or `--storage-root` (`run`), else
`STORAGE_ROOT_FOLDER`, created when absent, as before. A root flag is refused
alongside `--content-dir` or a set `STORAGE_CONTENT_DIR`, so the copy and the
node cannot open different trees. Shards and keys are the same in both layouts.
Neither layout checks what backs the directory (a mount, its durability or
sharing between replicas); verify the mount before copying into it. Badge art
keeps its own directory (`--to` or `BADGES_ASSETS_DIR`): `blobs badges` refuses
`--content-dir` and an art directory that overlaps the content tree.

The builder's item-files tree is selected the same way by `blobs builder-server`,
its `--verify` and `--repair`, and the check at the end of `run builder-server`:
`--item-files-dir DIR`, else `STORAGE_ITEM_FILES_DIR`, names the tree itself, an
existing absolute directory; without either it is `<root>/item-files` under `--to`
or `--storage-root`, else `STORAGE_ROOT_FOLDER`. A root flag is refused alongside
a named item-files tree, `blobs builder-server` refuses `--content-dir`, and a tree
that is, holds or sits inside the content tree is refused, as the node refuses it.
A `run` that checks both trees opens each from its own setting.

Camera uses `blobs camera-reel-service --from-dir --object-metadata` against an
offline source snapshot and original-object MIME JSONL inventory. It requires
`CAMERA_REEL_IMPORT_API_URL` and the target's filename/MIME schema capabilities. It copies exact original/thumbnail bytes, refuses changed
source-key mappings and conflicting UUIDs, and protects each bounded row batch
with the shared GC publication lock plus local hash verification. Camera dry
runs roll back each batch; missing thumbnails and unsupported URLs fail without
substitutes. See `sources/camera-reel-service/MAPPING.md` for prerequisites and
remaining origin, orphan-object and financial handover gaps.

Options of `run`:

| Option | Effect |
| --- | --- |
| `--dry-run` | Plans the walk a real run would take from the stored checkpoints, then loads every selected step of every selected source in one target transaction and rolls it back, so later steps and sources see what earlier ones would write. Prints row counts per step and keeps no rows. Each step's extract is staged whole under `--work-dir`, so `--batch-size` does not apply. The transaction holds the row locks of everything it loads until it ends, and sequences it draws from stay advanced (sequences are not transactional): run it when the target is not serving, or accept the gaps. |
| `--step NAME` | Only these steps (repeatable). |
| `--since TS` | Re-imports rows whose watermark is at or after `TS` (ISO 8601). Steps without a watermark re-scan fully. Refused while a step has an interrupted walk from another `--since`: finish it with a plain `run`, or pass `--restart`. |
| `--since last` | `--since` the last completed walk of each step, minus `--overlap` (what a plain `run` does too). An interrupted walk is resumed instead. |
| `--overlap DURATION` | How far back a catch-up re-reads (default `10m`). Set it above the longest source transaction plus the worst clock lag of any app that stamps a watermark. |
| `--restart` | Ignores the stored checkpoint and starts the step over. |
| `--keep-node-rows` | `builder-server` only: imports into a node that took builder writes, keeping the node's own rows and letting upstream win on a shared id or key (`sources/builder-server/MAPPING.md`, "Keeping the node's rows"). Refused on a run without `builder-server`. |
| `--allow-empty SOURCE/STEP` | Lets that step apply an empty upstream set (repeatable). A step that deletes the rows upstream no longer holds refuses an empty set while it has imported rows, since a wrong source database looks the same; pass this only after confirming upstream really holds none. |
| `--batch-size N` | Rows per batch (default 5000). |
| `--lock-timeout DURATION` | Gives up waiting for a lock after this long, on the source and the target (default `1m`, `0s` never). |
| `--statement-timeout DURATION` | Cancels a target statement after this long (default `30m`, `0s` never). The source extract stays open for the whole walk, so it runs with no statement, idle-in-transaction or transaction timeout, whatever the role or database sets. |
| `--work-dir DIR` | Where batches, and a dry run's whole extracts, are staged (default: the system temp directory). |
| `--skip-unconfigured` | Skips sources whose database variable is unset (with `all`). |
| `--storage-root DIR` | The node's storage root (default `STORAGE_ROOT_FOLDER`), whose `contents` tree runs of steps whose rows name blobs check. |
| `--content-dir DIR` | The node's content tree itself (default `STORAGE_CONTENT_DIR`), in place of `--storage-root`; an existing absolute directory. |
| `--item-files-dir DIR` | The node's item-files tree itself (default `STORAGE_ITEM_FILES_DIR`), which `run builder-server`'s check opens in place of `<root>/item-files`; an existing absolute directory. |

A manifest that does not validate blocks only the runs that select it or run
after it. `check` validates every manifest; with a source's variable set it compares
the extract's output columns with the manifest, and with `TARGET_DATABASE_URL`
set it runs each load against an empty `stage` and rolls back.
`tooling/tests/test_migration.py` does the latter against a fresh rendering of
`schemas/`, so a schema change that breaks a mapping fails the tooling tests.
The content cases run separately in `tooling/tests/test_migration_content.py`.
Run both suites from the repository root with
`python3 tooling/run-unittest-parallel.py -s tooling/tests -p test_migration.py -p test_migration_content.py`.
Each suite starts a throwaway cluster with `initdb` or uses the server at
`MIGRATION_TEST_SERVER_URL`. The suites create and drop databases there, under
per-run names they drop again afterwards; a server that is not local also
needs `MIGRATION_TEST_SERVER_DISPOSABLE=1`. Under `CI` a missing `psql` or a
`schemas/` that does not apply fails these tests instead of skipping them.

Connections take their credentials from the URL, passed to `psql` through
libpq environment variables, never argv. `sslmode` and the other TLS
parameters come from the URL or the operator's `PGSSL*` variables; a host that
is not local and names neither gets `sslmode=verify-full`, trusting the system
CA store unless `PGSSLROOTCERT` or `~/.postgresql/root.crt` names a CA (pass
`?sslmode=...&sslrootcert=...` for a provider CA such as RDS).

Database errors are printed terse, without the failing row; `--verbose-errors`
(before the command) adds PostgreSQL's DETAIL, which can print row values.

## How a step runs

Each step is a keyset walk over its extract query, ordered by its cursor:
`(watermark, key...)` when the step has a watermark, `(key...)` otherwise.
A walk runs one
`COPY (SELECT * FROM (<extract>) e [WHERE <cursor> >= <checkpoint>] [AND e.<watermark> >= <since>] ORDER BY <cursor>) TO STDOUT`
on the source, so the extract is evaluated once, in one snapshot, and the
stream is cut into batches on the client. Each batch:

1. takes the next `--batch-size` rows of the stream, skipping the committed
   checkpoint row a resumed walk reads again (two rows with an equal cursor,
   compared in SQL, stop the run: the key is not unique);
2. in one target transaction: creates the temporary table `stage` with the
   manifest's columns, copies the batch into it, runs the step's `load` SQL
   and records the batch's last cursor in `dcl_migration.checkpoint`;
3. commits.

A full batch commits while the stream continues; the last, short batch
commits only after the source finished the `COPY` without error, so a source
failure never ends a walk early.

Each batch also takes an advisory lock and checks that the checkpoint is
still the one this run last wrote, so two runs of one step cannot interleave.
A crash loses at most the batch in flight; the next `run` resumes the
interrupted walk after the last committed cursor. A step whose walk reaches
the end is marked complete; the next `run` re-reads from the earlier of that
walk's start and its last watermark, minus `--overlap`, so a row stamped
before the last read but committed after it is not lost. Loads are idempotent,
so the overlap only re-applies rows. A last watermark with no ISO form
(`infinity`, a year past 9999) is ignored; `-infinity` or a BC date makes the
next run walk the whole step. A step without a watermark re-scans fully
on every run. In a source with `shared_window = true`, a catch-up of each
step also re-reads from the earliest last walk start of the source's
watermark steps, minus `--overlap`, so every step reads again each row
stamped since the last run began. Without it, a row stamped between two
steps' snapshots reaches the first step on the next run but, when the run
took longer than `--overlap`, never the second, whose window starts at its own
later snapshot.

A source's `after` sources run first in the same run, or must have completed
a walk of every step on this target; otherwise the run stops, including when
`--skip-unconfigured` skipped them. Watermarks are compared with the source's clock, and a walk's
start time is read from the source, so `--since last` does not depend on the
machine running the tool.

The engine creates the `dcl_migration` schema (`checkpoint`, `blob_inventory`,
`blob_missing`, `world_limit_seeded`, and the `*_loaded` records some loads
keep of what they wrote, so reconcile steps delete only imported rows and
re-runs leave rows the node changed alone) in the target on the first real run. It is outside the
catalyst schema, which only checks for missing objects; drop it when the
migration is over.

Deletions in a source are not detected: a re-run upserts, it never removes
rows that disappeared upstream. A load may map an upstream soft-delete or
status column. A `whole = true` step (no watermark) stages its full extract
in one batch on every run, never resuming part way, so its load sees the
whole upstream set and can delete what is missing from it; it must only
delete rows it can prove an import wrote (the notifications-workers
reconcile steps keep a record in `dcl_migration`). Its set must fit one
transaction.

## Manifests

`sources/<name>/source.toml`:

```toml
name = "places"                                   # matches the directory
repository = "github.com/decentraland/places"
revision = "<commit the mapping was written against>"
database_env = "PLACES_DATABASE_URL"
after = []                                        # sources migrated first
shared_window = false                             # optional: see "How a step runs"
notes = """What is not migrated and why."""

[[step]]
name = "place"                                    # [a-z0-9_], unique in the source
targets = ["explore.place", "explore.place_moderation"]
extract = "place.extract.sql"                     # one SELECT on the source
load = "place.load.sql"                           # SQL on the target, reads `stage`
key = ["id"]                                      # unique, non-null in the extract
watermark = "updated_at"                          # optional non-null timestamptz
whole = false                                     # optional: true loads the full extract in one batch
requires = "places"                               # optional: a source relation; without it the step reads nothing
columns = [                                       # the extract's output, in order,
  { name = "id", type = "uuid" },                 # typed for the target
  { name = "updated_at", type = "timestamptz" },
]
```

Steps run in manifest order; order them so a load never needs rows a later
step writes. Rules for the SQL:

- **extract**: a single `SELECT`, no `ORDER BY`, `LIMIT` or trailing `;`.
  Output exactly `columns`, by name. Cast upstream enums and domain types to
  `text`; output timestamps as `timestamptz` (an upstream
  `timestamp without time zone` holding UTC becomes `col AT TIME ZONE 'UTC'`).
  Key and watermark columns are never null.
- **load**: runs inside the batch transaction; no `BEGIN`, `COMMIT`, `VACUUM`,
  `TRUNCATE` or `\` commands. psql variables `:'source'`, `:'step'` and
  `:dry_run` are set. Idempotent: `INSERT ... ON CONFLICT ... DO UPDATE`, so
  replaying a batch yields the same rows. Preserves source identifiers. Never
  deletes or truncates target rows unless the manifest notes say why. Never
  undoes a change the node made after the import: re-runs re-read rows (the
  overlap, full re-scans, `whole` steps), so an upsert of a row the node also
  writes keeps the node's newer state (a lifted ban, a revoked grant, a changed
  setting). Sessions run with `TimeZone=UTC`.
