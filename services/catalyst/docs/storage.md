# Blob store directories

The node keeps public content and private Builder blobs in separate trees,
optionally binds restricted report evidence, and spools uploads in a scratch
root. `STORAGE_ROOT_FOLDER` places the default trees and scratch root:

| Directory | Default | Override |
| --- | --- | --- |
| Content tree (`<shard>/<cid>`) | `<STORAGE_ROOT_FOLDER>/contents` | `STORAGE_CONTENT_DIR` |
| Builder item-files tree (`<shard>/<cid>`) | `<STORAGE_ROOT_FOLDER>/item-files` | `STORAGE_ITEM_FILES_DIR` |
| Upload scratch root | `<STORAGE_ROOT_FOLDER>/tmp` | `STORAGE_SCRATCH_DIR` |
| Restricted report-evidence tree (`<shard>/<cid>`) | none | `STORAGE_REPORT_EVIDENCE_DIR` |

Each override is optional, takes an absolute path and selects only its own
directory; the others stay under `STORAGE_ROOT_FOLDER`. With none set, the node
opens the same paths it always has. The upload spools keep their names under
the scratch root: `content-uploads`, `worlds-uploads` and `item-videos`.
`UPLOAD_SPOOL_FOLDER` still overrides the content upload spool.

The report-evidence tree exists only when `STORAGE_REPORT_EVIDENCE_DIR` names
it. New player-report attachments then go there, and only the moderator
evidence route reads them, so knowing a CID reveals nothing through the
content routes or the gateway alias, which never alias this tree. Without it,
new attachments go to the content tree as before while that tree is
`<STORAGE_ROOT_FOLDER>/contents`; once `STORAGE_CONTENT_DIR` moves the content
tree, the intake refuses new attachments (503) instead of publishing them there.
Each evidence row records its tree, so stored attachments keep their reads.

The directories must not overlap: every command that opens the store
refuses two of them that are the same or one inside the other, so a content
route, the gateway alias or the collector cannot reach another tree's files. When
scratch is on another filesystem than a tree, storing a spooled part copies
it instead of hard-linking it. Nothing else in a tree needs a hard link: a
store, a re-key and a put-back link where they can and otherwise probe the
path again and rename, and a
file moved aside for re-verification goes to a staging name by rename, and
the staging sweep removes it if its process dies. A tree may therefore sit on
a filesystem that refuses hard links, such as Amazon S3 Files. Existence and
age checks open the file instead of statting the path, so an NFS client's
attribute cache cannot report a file another host removed.

The content and item-files claims, mounted by the EFS CSI driver as NFS 4.2
with `local_lock=none`, were measured from two pods on different nodes
([ADR, Measured mount semantics](../../../docs/adr/2026-11-24-node-volume-layout.md#measured-mount-semantics)):

- a rename over a target is atomic for readers on the other pod, an exclusive
  create succeeds on one pod only, and an exclusive `flock` excludes the other
  pod and is released when its holder dies;
- hard links are refused (`EMLINK`), file and directory `fsync` succeed, and a
  file staged, synced and renamed on one pod reads on the other with a
  matching checksum;
- a delete or attribute change is seen by the other pod's first check, which
  ran up to about 4 s later, so a shorter cache is not ruled out;
- a descriptor on a file another pod deletes fails its next read with
  `ESTALE`; only the client that unlinks a file it holds open keeps reading
  it.

So an open descriptor does not protect a read from a delete on another pod,
nor from a rename of a new file over the path (measured: the read fails with
`ESTALE`; setting the file's times by path does not disturb it). A store
keeps a blob already stored with the same length in place and sets its
modification time; it fails, and may be retried, when it cannot open the
stored blob or set its time, rather than replace it. A store that could not
set the time fails as `StorageError::NotRefreshed`, which every route that
stores answers with 503 and `Retry-After: 5` (`REFRESH_RETRY_AFTER_SECS`):
the content deploy and partial upload routes answer their own 503 with
`Retry-After` for any store failure, and peer sync records it as a failed
deployment it retries. Only a file of another
length is replaced, and its readers are cut. Where links work a new blob is
published by `link(2)`, which never replaces a copy another writer stored
meanwhile; where they do not (`EMLINK` on these claims) the path is probed
again right before the rename. A window read that ends before the
file's size is an error, never a short answer.

## Commands that open the store

`serve`, `storage gc`, `storage migrate-report-evidence`, `camera-reel import`
and `content repair-profile-snapshots` read the same five settings, as
variables or as `--storage-root-folder`, `--storage-content-dir`,
`--storage-item-files-dir`, `--storage-report-evidence-dir` and
`--storage-scratch-dir`. Run maintenance with the environment `serve` uses, so
it opens the same trees.

## Moving existing report attachments

Until `STORAGE_REPORT_EVIDENCE_DIR` binds the restricted tree, evidence of the
legacy layout is stored in the content tree, which `/contents/{cid}` serves to
anyone who knows the hash; `serve` logs a warning at startup while the report
intake (`SOCIAL_WRITES_ENABLED`) is on in that layout. `BADGES_ASSETS_DIR`,
served at `/badges/assets`, must neither contain nor lie in a blob tree:
`serve` refuses to start otherwise.

1. Stop old evidence writers and disable destructive collection. Apply the
   additive schema migration and bind `STORAGE_REPORT_EVIDENCE_DIR` to the same shared directory on every
   `serve` replica and on the maintenance environment. A replica without it
   keeps writing attachments to the content tree, and answers 503 for an
   attachment another replica stored in the restricted tree. Do not restart
   old binaries after rows name the restricted tree. For rollback, keep the
   upgraded authorized reader until a verified reverse migration is available;
   switching the directory setting alone does not move rows or bytes back.
2. Run `catalyst storage migrate-report-evidence` and review its counts; it
   writes nothing without `--apply`. With `--apply` it copies each attachment
   still in the content tree, checks that the copy hashes to the recorded CID,
   and only then switches the rows naming it to the restricted tree, under the
   store lock. A missing, withheld or mismatched file stays where it is. One
   run walks every candidate once; when `candidates` equals `missing` plus
   `mismatched`, only files that cannot move are left, and the warnings name
   them.
3. Run `catalyst storage gc` without `--delete` and check that it would remove
   only the old public copies. Then run it with `--delete`. A copy that a
   public record also names, such as a poster with the same bytes, stays in
   the content tree.

The blob copy of `tooling/migration` writes into the directory
`--content-dir` or `STORAGE_CONTENT_DIR` names, which must already exist, and
otherwise below `<root>/contents` (`--to <root>` or `STORAGE_ROOT_FOLDER`). The
builder's item files go, the same way, to `--item-files-dir` or
`STORAGE_ITEM_FILES_DIR`, else `<root>/item-files`. It reads no scratch override
([importer](../../../tooling/migration/README.md)).

## Operational requirements

They bind directories and nothing else:

- No file is moved, copied or migrated. Pointing an override at a new
  directory opens that directory as it is; an empty one serves no existing
  blob. Copy and verify the files before switching.
- The settings do not verify that a directory is a mount point, durable or
  shared between replicas. A missing directory is created, as
  `STORAGE_ROOT_FOLDER`'s are. Verify the backing mounts before enabling writes.
- These settings bind content, item files and upload scratch. They do not
  configure other durable stores or establish recovery guarantees.
- Every process that writes a tree runs as the uid that owns its blobs. A store keeps
  a blob already there and restarts its age (`utimensat`), which a blob of
  another uid refuses, so that store answers 503 until the blob's ownership is
  repaired. A tree whose root another uid owns opens with a startup warning
  naming the root, its owner and the process uid. The container
  image runs as uid 1000, and an S3 Files access point that sets
  `posixUser` makes every file written through it that uid's.
- A gateway serving `/contents` from disk must mount the directory
  `STORAGE_CONTENT_DIR` names. Use `GATEWAY_CONTENT_DIR` on gateway versions
  supporting it; otherwise expose the tree as `<GATEWAY_STORAGE_ROOT>/contents`
  ([gateway settings](../../../infra/gateway/README.md)).

## Collection and file use

Content, Builder item files and bound report evidence have separate reference
catalogs. A private draft keeps its item-file copy; a public reference keeps
its content copy; an evidence row keeps the copy in its recorded tree. Missing
catalog columns refuse deletion. The periodic destination-staging sweep visits
every bound CID tree.

The staging sweep removes only an abandoned staging file it can attribute: a
`.tmp` whose name carries a writer's 32-hex token beside that writer's `.own`
owner file. It counts and keeps every other `.tmp`, such as a crash leftover
from before owner files or the importer's `<name>.import-<token>.<seq>.tmp`
(`tooling/migration/blobs.py`). An operator removes those with no writer
running on the tree: list the `.tmp` files under the tree's shard directories
that are older than a day and delete them; a blob is never stored under a
`.tmp` name, so this removes no stored blob.

`POST /worlds-content-server/gc` deletes unless `dry_run=true`;
`catalyst storage gc` only reports unless `--delete`. A candidate whose age
cannot be read, during the walk or again under the store lock, is kept and
counted as `failed`, and the pass goes on to the other candidates; a run with
a non-zero `failed` is not a clean pass.

A blob stays stored for the whole transfer that serves it. On the shared
trees a delete by another pod fails the next read of a descriptor already
open (`ESTALE`), so the content blob routes and the Builder's file route hold
a database pin that scheduled and immediate reference-based deletion honor:

- A body of at most 256 KiB, whole or ranged, is read into memory before the
  response starts and needs no pin.
- A larger body the node streams itself holds a stream pin from before its
  first byte until the body ends or the client drops it. The node renews the
  pin every 60 seconds; a pin whose process died expires within 5 minutes.
- A whole-file GET behind the gateway alias is handed to nginx under a pin
  sized for the transfer: 60 seconds plus the file's size at 64 KiB/s. A file
  that would need more than 1 hour (about 221 MiB) is not handed over; the
  node streams it under a stream pin.

If no pin can be recorded for a body over 256 KiB within 5 seconds, the route
answers 503 and streams nothing; a smaller file is served from memory. If the
pin's check finds the file already deleted, the route answers 404. A deletion
waiting for in-flight writes does not hold pins back: it tries for its lock
and never queues for it, and under steady writes it defers. `catalyst serve`
refuses to start on a database whose sessions are read-only (a standby, or
`default_transaction_read_only` set), since it could record no pin.

These transfers can still be cut part way:

- a gateway transfer slower than 64 KiB/s on average that is still running
  when its pin expires (the pin lives twice its window);
- a body from a pod that could not reach the database to renew its pin for
  more than 105 seconds, while another pod deleted the blob;
- a gateway that first opens the path after its window;
- a read of a blob found corrupt (another length than the one being stored),
  which a store replaces.

A cut transfer is of a blob nothing references any more, or of a corrupt one. The client receives
fewer bytes than `Content-Length` announced, never a short complete response.
`storage_stream_pin_lapses_total` counts stream pins that were not renewed in
time. `storage_body_cuts_total{reason}` counts bodies the node streamed that
ended before their last byte (`estale`, `not_found`, `other`), and the node
logs each one with its namespace, CID, bytes sent and expected and the read
error; a body the client drops is not counted, and a gateway transfer is not
seen.

Run `catalyst schema migrate` before starting the new binary. The additive
object pass creates `ops.blob_handoff_pins` with fillfactor 70; no database
reset is required. A database that already holds the table keeps its
fillfactor until an operator runs
`ALTER TABLE ops.blob_handoff_pins SET (fillfactor = 70);`, which locks out no
reader or writer and rewrites nothing (`DATABASE.md` "Blob handoff pins
workload").
Disable destructive collection during the upgrade until every process that
can delete files honors the new pins. An older process does not read them.

Peer snapshot downloads use `peer-snapshots` below the scratch root through
parsing and deployment. Their ownership locks, and those of entity uploads,
Worlds uploads and Builder videos, protect active work even when a process
pauses beyond the stale threshold. Cleanup preserves unrecognized entries and
uncertain ownership. Destination-staging ownership and total scratch capacity
remain requirements for the mounted-layout rollout.

## Generator work volumes

`GENERATOR_CONFINEMENT=off` (the default) preserves the configured baker
behavior. `GENERATOR_CONFINEMENT=strict` requires Linux Landlock ABI 3 or
newer, a supported ext4 or XFS block filesystem and a separate work volume for
the imposter baker. Set `IMPOSTER_BAKES_DIR` to an existing absolute directory
on that volume. The confinement limits writes only: a child may read anything
its user can, and Landlock does not cover metadata changes (mode, timestamps,
extended attributes) to files that user owns. A generator child gets only the
environment its caller sets plus the search path, locale, display and GPU driver
variables (the Vulkan loader's `XDG_DATA_DIRS` and `XDG_CONFIG_DIRS` included), CA
bundle, proxies, Rust logging and the renderer's `BOIMP_*` tuning
(`generator_work::inherited`),
never the node's secrets; unconfined, it also keeps the node's `HOME`, `TMPDIR`,
`XDG_RUNTIME_DIR`, `USER` and `LOGNAME`. Strict mode refuses a baker display wrapper. It
refuses startup when the work mount shares its filesystem with the configured
blob trees, uploads, caches or publications. Missing protected directories are
checked using their nearest existing ancestor; mount all final storage before
starting the node.
With `ASSET_BUNDLES_DIR` or `IMPOSTERS_DIR` set, the matching pod-local store
(`AB_CDN_CACHE_DIR`, `BVIMPOSTERS_STORE_ROOT`) is never created, opened, swept
or evicted, and every request starts as a miss on the shared root. A store left
from before still holds its files: the node logs a warning naming it at startup
while it is not empty, and the operator deletes it once the shared root serves.
With `IMPOSTERS_DIR` and `BVIMPOSTERS_BAKE_ENABLED` the node refuses to start
without `IMPOSTER_BAKES_DIR`.
`AB_CDN_CACHE_DIR` is still compared with `ASSET_BUNDLES_DIR`: the node refuses
to start when one contains the other. `BVIMPOSTERS_STORE_ROOT` is not checked.

`IMPOSTERS_DIR` keeps each archive at
`realms/<name>/<level>/<x>,<y>.<crc>.zip`, where `<name>` is a realm's
canonical name in the realm table. `BVIMPOSTERS_REALMS` sets the table as
`name=spelling[,spelling…];name=…` and must be the same on every replica.
A request reads only `realms/<name>/` and the directories named after that
realm's configured spellings, so every spelling archives were published under
before must be listed: a `realms/*` directory no entry reads is never served
and its tiles are baked again. At startup the node logs one warning naming
up to 20 such directories.
Without any entry, the table still names the node's own main realm `main`:
every address under `PUBLIC_URL` at which the node answers that realm's about
document (`<PUBLIC_URL>`, `<PUBLIC_URL>/main`,
`<PUBLIC_URL>/realm-provider-ea/main`, `<PUBLIC_URL>/realm-provider-ea`),
which includes the `<origin>/realm-provider-ea/main/about` the web client
names Genesis by, and the upstream's realm. An entry that names one of the
node's addresses takes the others into its realm.
A realm the table does not name, every world included
(`<origin>/worlds-content-server/world/<name>/about` as its realm), is
answered as a node without `IMPOSTERS_DIR` answers any realm: the archive is
read through to the upstream by tile and crc, under the upstream's own realm
key, and served with the same headers (`x-bvi-source: cdn`, the crc as
`ETag`, immutable `Cache-Control`). Nothing of it is kept on the mount, in
the ledger or in the bake queue: only a copy in a memory cache of its own
(keyed by tile and crc, bounded by `BVIMPOSTERS_MEM_CACHE_BYTES`, apart from
the upstream realm's, whose publication it never shadows), with one fetch
per key at a time and an upstream miss remembered for a minute. The fetch
takes one of 2 upstream slots of its own, never one of the 8 of the table's
realms, and a request that waits 5 s for one answers 503; it keeps the
upstream's 30 s deadline and body cap, a tile outside the bake bounds is
never fetched, the crc's `ETag` answers 304 before any fetch, and no
directory under `realms/` is read for it: no realm's archive stands in for
another. Its spec is a 404, and so is every such request on a node without
an upstream. Only a request whose realm
resolves to the name of the upstream's realm publishes what the upstream
serves, under `NODE_POSTURE=mirror` too.
`BVIMPOSTERS_BAKE_REALM` names the realm whose misses are baked and is
required to bake. `catalyst bvimposters seed --realm` takes a name or a
spelling of the table, and `catalyst bvimposters quarantine` refuses to run
with `IMPOSTERS_DIR`.

With `IMPOSTERS_DIR`, the bake queue is the `ops.imposter_bakes` table, not
files. Every replica with `BVIMPOSTERS_BAKE_REALM` queues a missed tile of
that realm there, and the replica with `BVIMPOSTERS_BAKE_ENABLED` that holds
the `imposters-bake` lease bakes it, one tile at a time. A miss is therefore
baked whichever replica saw it, provided that replica has the same
`BVIMPOSTERS_BAKE_REALM` as the baker and some replica can hold the lease: a
replica with `FLEET_JOBS_ENABLED=false` and no `FLEET_JOBS_STANDBY` never takes it, and logs a warning
at startup when it is configured to bake. A lease lost or a shutdown while
the renderer runs kills the renderer and gives the tile back; once the
renderer has ended, the baker publishes what it wrote and records the bake
before it stops. A tile with no published archive is baked before any
rebake (a request for another crc of a tile already published), whatever
the request names: the replica reads which it is from the publications.
`BVIMPOSTERS_BAKE_QUEUE_DEPTH` (1 or 2) bounds the never-baked tiles of a
realm queued or baking across the fleet, and the rebakes only while all
open rows stay under it, so rebakes never keep a never-baked tile out; it
must be the same on every replica. A miss of a tile that is queued, baking,
resting or refused does not hold back the other tiles; only a full queue or
an unreachable database makes a replica stop asking that class, for 5
seconds. The rows also hold
each tile's failure count, its 10-minute cooldown after a bake and its
refusal after `BVIMPOSTERS_BAKE_MAX_FAILURES` failures, which therefore
survive a restart and a change of lease holder. `IMPOSTER_BAKES_DIR` then
holds only the renderer's staging, and stays local to the baker.
`/bvimposters/status` shows the queue on each of those replicas, at most 10 seconds
old, with the queued rebakes in `bake_queue_rebakes`.

`AB_CDN_STORE_ON_REQUEST` (default `true`) decides whether an `/ab-cdn`
request stores what it fetched. With `false`, requests serve from the sources
and the stored copies but write neither the `ASSET_BUNDLES_DIR` mount nor
manifest rows and retire nothing; use it when the conversion job
(`ABGEN_LAMBDA_FUNCTION`) is the only publisher.

A denied entity's shared `v<n>/assets/…` bundles are retired with its
manifest when no live manifest lists them; an entity merely not held keeps
them. A manifest completion that stores nothing and finds its entity denied
retires the shared bundles it placed that no live manifest lists. The
denylist is enforced with or without `ASSET_BUNDLES_DIR`: a denied entity's
keys answer 404 and leave the pod-local cache too. Replicas still holding such a bundle in memory serve it until it is
evicted, and a later request streams it from the sources: denial stops a
shared bundle being stored, not served (`DATABASE.md` "Asset-bundle
manifests workload").

Profile pictures are drawn by the separate `catalyst profile-images` worker,
not by `serve`; it scales by its job backlog and keeps its render work in its
own container. It opens the blob store from the same `STORAGE_*` settings as
`serve` and stores pictures through the same store lock, so set the same
`STORAGE_*_DIR` values on both. `GENERATOR_CONFINEMENT` does not apply to the
worker's renderer; confining it is a follow-up.

Each caller keeps its existing ownership lock through execution, reading the
result and publication. The child and its descendants receive write access only
inside that claimed job directory (plus the selected GPU character devices).
HOME, TMPDIR and XDG paths point inside the job. Standard output and error are
drained continuously with at most 64 KiB retained per stream. A timeout or
cancellation kills the child process group; the abandoned-work collector cannot
claim the work while its owner holds the lock.

The mount-table and filesystem checks establish local separation, not the cloud
volume's configured capacity or expected physical identity. Before activation,
verify a fixed-size backing volume, production kernel support and replacement
behavior. These checks do not reserve capacity for uploads or bound the combined
use of upload spools, peer snapshots and caches. That admission policy and
shared-filesystem lock recovery remain deployment blockers under the
[node-volume decision](../../../docs/adr/2026-11-24-node-volume-layout.md).
