# ADR: Shared files, pod-local work and retained node state

- Status: Proposed
- Date: 2026-11-24
- Revised: 2026-12-08

## Context

The Catalyst API image sets `STORAGE_ROOT_FOLDER=/data/content`, together with
`HOME=/data` and a working directory of `/data`. In the Kubernetes deployment,
`/data` is a generic ephemeral gp3 volume that is deleted with its pod. Two
nested mounts, `/data/content/contents` and `/data/content/item-files`, use
separate access points on Amazon S3 Files. A pod replacement preserves files
under those two mounts and discards everything else under `/data`, including
upload spools, the asset-bundle cache and the imposter store. The API runs one
replica with the `Recreate` strategy, so the old pod and its volume are gone
before the new pod starts. Pulse runs in the comms pod and keeps its replay
journal at `/tmp/pulse-replay.tsv` on an `emptyDir`.
[API image](../../infra/containers/images.nix) · [Deployment and mount layout](https://github.com/decentraland/dcl-one-infra/blob/118d8a9b61e2a0c829d1479ff3f89dc9fbae7030/README.md#L790-L800) (§ Blob store pilot)

Upload spools belong on pod-local scratch. Asset bundles and imposter
archives belong on shared mounts: every replica serves the same file for a
key, so one copy serves the fleet, and the conversion job's results are kept
beside the upstream copies. Pods read those mounts through read calls that
change nothing there and add files only through a publish path. The current keyed file caches assume one process
per root and keep that limit wherever a pod-local cache remains.

This record does not enable more than one API replica. The two-pod checks in
Acceptance run in a separate environment.

Profile pictures are drawn by the separate `catalyst profile-images` worker
([ADR](2026-12-01-profile-image-worker.md)), which runs as its own deployment
and scales by its job backlog, outside the API's single replica. It opens the
blob store from the same `STORAGE_*` settings as `serve`, so its pictures land
in the content tree `serve` reads. Its render work stays in its own container.
This record does not confine the worker's renderer; that is a follow-up.

## Decision

The node uses two top-level path prefixes. Choose the prefix by who needs
access to the same files.

| Top-level prefix | Who uses it | Storage |
| --- | --- | --- |
| `/shared` | Every replica needs the same files. Each domain authorizes its readers. | Each child namespace has a durable shared mount. Backup and restore cover the namespaces the table marks as authoritative. |
| `/local` | One pod or process owns the files at a time. | The child directory determines whether the files can be discarded or must follow the owner to a replacement pod. |

Under `/local`, choose the directory by how long its contents must live.

| Local directory | Placement | Lifetime |
| --- | --- | --- |
| `/local/scratch` | Pod-local EBS | Protect work in progress. Reclaim abandoned files after the request or job's recovery window. |
| `/local/cache` | Same EBS volume and capacity budget as scratch | Create only when a workload needs disposable copies. Each pod may evict completed entries. |
| `/local/state` | A separate retained volume bound to the logical owner | Survives replacement of its single writer. Pulse mounts its replay journal here and follows its own recovery protocol. |

Name each namespace for its data. The storage crate declares its owner,
key format, readers, writers, required filesystem operations, cleanup policy
and backing store. Callers receive a handle for the namespace.

### Where the bytes go

Use `/shared/content` for immutable bytes that Catalyst may deliver by
content identifier (CID) under its content-serving and moderation rules.
Changing the bytes gives them a new CID. For a new writer, check how a reader
finds the file, who may read it, and what must survive a pod replacement.

| Data | Current path or setting | Proposed container path | Why it belongs there |
| --- | --- | --- | --- |
| Catalyst entities and files, world scene assets, published snapshots and content-route media. Authoritative. | `<STORAGE_ROOT_FOLDER>/contents/<shard>/<cid>` | `/shared/content/<shard>/<cid>` | Entities refer to assets by CID. A world scene and a Catalyst deployment can share the same texture and its lifetime follows the references to that CID. |
| Builder wearable and emote assets, draft and published, including accepted item videos. Authoritative. | `<STORAGE_ROOT_FOLDER>/item-files/<shard>/<cid>` | `/shared/item-files/<shard>/<cid>` | The Builder decides every read: a draft's files are readable by its signers and managers, and the files of a published or curated item by anyone, through `/v1/storage/contents/{hash}`. The content routes and gateway alias never read this tree. |
| Badge images and models. Authoritative. | `BADGES_ASSETS_DIR/<catalog-path>` when configured | `/shared/badge-art/<catalog-path>` | The catalog names a stable path. An admin can replace the image at that path and every replica must serve the replacement at the same URL. |
| Player-report attachments. Authoritative. | Common content store, referenced by the evidence row | `/shared/report-evidence/<shard>/<cid>`, with moderator-authorized reads | A moderator reads an attachment through its report. Keeping evidence in a separate tree preserves that access decision even when a caller knows the CID. |
| Asset bundles and LOD outputs | `<AB_CDN_CACHE_DIR>/store/<upstream key>`, a per-pod read-through cache (code default `/var/lib/catalyst/ab-cdn`, image `/data/ab-cdn`) | `ASSET_BUNDLES_DIR=/shared/asset-bundles`, keyed `<producer key>`; the pod-local cache is not created | Every replica serves the same bytes for a key. Keeping the producer's keys lets the conversion job publish its results beside the upstream copies. |
| Asset-bundle manifests | The pod's memory | PostgreSQL, `ops.asset_bundle_manifests` | The producer rewrites a manifest in place. A row orders a replacement and a removal by one statement on every replica, whatever a mount's attribute cache says. |
| Completed imposter archives | `<BVIMPOSTERS_STORE_ROOT>/store/<level>/<x>,<y>.<crc>.zip` (code default `/var/lib/catalyst/bvimposters`, image `/data/imposters`) | `IMPOSTERS_DIR=/shared/imposters`, keyed `realms/<name>/<level>/<x>,<y>.<crc>.zip` by canonical realm name, such as `realms/main/…`; the pod-local store is not created | Every replica serves the same archive for a tile of a realm. Realms can hold different tiles at the same coordinates, and the CRC changes when the tile's scenes change. |
| Imposter archives set aside by the operator | `<BVIMPOSTERS_STORE_ROOT>/quarantined/` | None: `catalyst bvimposters quarantine` refuses to run with `IMPOSTERS_DIR` | Setting a published archive aside is open work. |
| Imposter bake queue and bake failures | `bake/wanted` and `bake/inflight` markers and `quarantine.json` under `BVIMPOSTERS_STORE_ROOT` | PostgreSQL, `ops.imposter_bakes` | A miss on any replica must reach the baker, and a tile that keeps failing must stay refused after the baker moves. |
| Incoming entity, world scene and item video uploads | `<STORAGE_ROOT_FOLDER>/tmp/{content-uploads,worlds-uploads,item-videos}`; only `content-uploads` honours `UPLOAD_SPOOL_FOLDER` | `/local/scratch/entity-uploads`, `/local/scratch/world-scene-uploads`, `/local/scratch/item-video-uploads` | A request owns only its incomplete parts. An accepted resumable batch is already in `/shared/content` with its pending receipt before it is acknowledged. |
| Peer snapshot download in progress | `peer-snapshot.<token>.<seq>.tmp` in the CID's content shard | `/local/scratch/peer-snapshots` | The sync worker verifies and processes this input locally. A failed download can restart from the peer. |
| Avatar render work, including the renderer's log and its XDG data, cache and config | In the profile-images worker's container: `PROFILE_IMAGES_RENDER_WORKDIR`, defaulting to `.render-tmp` under `PROFILE_IMAGES_CACHE_DIR` (image `/tmp/profile-images`) | Unchanged: the worker's own container | `serve` runs no renderer and never reads this work. Only the finished pictures, stored in the content tree, outlive a render. |
| Imposter render work: the staged ZIPs, log and engine XDG directories of one bake | `<BVIMPOSTERS_STORE_ROOT>/tmp/bake-<uuid>` | `IMPOSTER_BAKES_DIR=/local/scratch/imposter-bakes`, one `<uuid>` directory per bake | The baker owns the in-flight render. It publishes a completed archive to `/shared/imposters`. |
| Pulse handshake replay journal, lock and compaction files | `PULSE_REPLAY_STATE_PATH`: code default `data/pulse-replay.tsv` relative to the working directory, set to `/tmp/pulse-replay.tsv` in Kubernetes | `/local/state/pulse-replay/journal.tsv` and its siblings on the retained claim `comms-pulse-state` | Pulse refuses handshakes signed before it started. The journal covers handshakes signed after a restart within the clock-skew window, which only the previous journal remembers. |

World permissions, player storage, catalog records and upload receipts stay in
PostgreSQL. Preserve domain-specific read policies for derived media, including
moderation on content delivery. Determine the intended delivery scope of each
MLS payload with its owner before assigning it to a restricted tree.

### Write and read contracts

- **Content-addressed files.** Hash and validate incoming bytes and compare any
  supplied CID. Preserve the four-hex shard, the first two bytes of the SHA-1
  of the CID string. Spool request parts locally. S3 Files refuses hard links,
  so publishing a file from EBS copies it to a unique staging name in the
  destination shard, syncs it, then renames it into place within that
  filesystem. A CID names its bytes, so concurrent writers of one CID place
  the same bytes. An ordinary publish keeps an existing file of the same length and refreshes its modification
  time, and fails rather than replace it when the refresh fails; it does not re-verify the
  existing bytes. A new file is placed by `link(2)` where the filesystem has links, so a copy
  another writer placed first is kept, and otherwise by a rename right after a second probe.
  Only a file of another length is replaced. A corrupt-file repair
  verifies the replacement and coordinates with the collector. The
  remote-deploy eviction of a corrupt entity file, which renames it aside and
  unlinks it today, moves to the storage handle.
  [Blob writer](../../services/catalyst/storage/src/content.rs)
- **References and collection.** A writer that commits a reference to bytes it
  did not just store holds the shared PostgreSQL advisory lock while it checks
  the bytes and commits. A resumable batch instead writes its pending receipts
  before its bytes and takes no store lock; the collector reads those receipts.
  On a shared tree, the existence check opens the file: an NFS client can
  answer a `stat` from its attribute cache after another pod deleted the file,
  while an open revalidates with the server. The collector rechecks age and
  reachability under the exclusive lock, including pending rows, embedded
  content lists and configured scene pins. Resolve references by namespace and
  CID so each copy has its own lifetime. Publish between namespaces through the
  destination writer, including its validation and limits. Restricted routes
  authorize the owning record before revealing bytes or existence. The
  optional gateway alias reads the content tree through a `readOnly` volume
  mount; the node's IAM role can write, so the mount flag is the only
  restriction. It serves only after the application's delivery decision. The
  `<shard>/<cid>` shape it reads is a contract shared with the import tooling
  and changes only together with both.
  [Collector](../../services/catalyst/storage/src/gc.rs) ·
  [Partial deployments](../../services/catalyst/content/src/partial_deployments.rs)
- **Asset bundles and imposters.** `/shared/asset-bundles` and
  `/shared/imposters` each have a durable mount of their own. Keys, writers,
  readers, removal and the trust placed in each party follow the protocol in
  [Shared asset-bundle and imposter mounts](#shared-asset-bundle-and-imposter-mounts).
  CID garbage collection has no deletion authority on these mounts.
  [Lambda key layout](https://github.com/decentraland/abgen/blob/2ffe9780367b51922de428f7395ca4d38950e960/lambda/README.md#cdn-key-layout-mirrors-prod-exactly) ·
  [Bundle writer](https://github.com/decentraland/abgen/blob/2ffe9780367b51922de428f7395ca4d38950e960/crate/src/live.rs#L1133-L1166) ·
  [Baker](../../rendering/bevy-explorer/source/crates/imposters/src/bake_scene.rs) ·
  [Archive path and URL](../../rendering/bevy-explorer/source/crates/imposters/src/imposter_spec.rs)
- **Badge art.** Give `/shared/badge-art` its own access point. For example,
  `/badges/assets/traveler/starter/2d/normal.png` resolves directly to
  `/shared/badge-art/traveler/starter/2d/normal.png`. Preserve admin
  authorization, catalog-path checks and upload format limits. The keyed
  writer validates each segment, creates the parent directories, writes
  and syncs a temporary sibling, then renames it over the target. Readers
  keep the stable URL. The importer uses the same key and replacement rules.
  [Badge writer](../../services/catalyst/social/src/badges/assets.rs)
- **Local work.** Charge incoming writes to caller limits before reading the
  body. Bound combined cache, spool and renderer usage on each pod, leaving
  room for concurrent uploads. Evict completed cache files before refusing new
  work. Each pod sweeps its recognized abandoned work while protecting active
  owners. Today the content and worlds spools are swept once at startup, by
  their `<pid>-<32 hex>` directory names and an age of at least the upload and
  processing windows plus an hour; item videos are swept by file age after an
  hour. Neither sweep checks whether the owner is alive. Preserve unknown files
  and stable namespace names.
- **Replay state.** Pulse keeps its journal on the retained `ReadWriteOncePod`
  claim `comms-pulse-state`, so a second pod cannot mount it even on the same
  node. Pulse takes its deployment session lease before it opens the journal.
  Preserve exclusive locking, append, sync and whole-file compaction. The
  claim carries a marker written when the journal is first created. When the
  marker exists and the journal is missing or unreadable, Pulse refuses to
  start. When neither exists, as on a new or re-created volume, Pulse creates
  both and keeps admission closed until one clock-skew window (60 seconds)
  after its start, so no handshake the lost journal could have recorded is
  accepted. Today opening a missing journal creates an empty one and admission
  opens at once. A retained single-AZ volume covers pod replacement. Cross-AZ or
  multi-active replay authority requires a separate design.
  [Journal](../../services/catalyst/comms/src/pulse/hardening.rs)

### Measured mount semantics

Two pods on different nodes ran one probe against the content claim and the
item-files claim, each mounted by the EFS CSI driver as NFS 4.2 with
`local_lock=none`. On both claims:

- **Rename.** A rename over an existing target is atomic for a reader on the
  other pod: it reads the old file or the whole new one, never a torn one.
- **Exclusive create.** A create that must not find the file (`O_EXCL`)
  succeeds on exactly one pod.
- **File locks.** An exclusive `flock` excludes the other pod and is released
  when its holder dies.
- **Hard links.** `link(2)` is refused with `EMLINK`.
- **Durability calls.** `fsync` of a file and of a directory both succeed. A
  file staged, synced and renamed on one pod is read on the other with a
  matching checksum.
- **Visibility.** A delete and an attribute change made on one pod are seen by
  the other pod's first check. Those checks ran up to about 4 s after the
  change, so an attribute or lookup cache shorter than that is not ruled out.
  No lookup answered from a cached miss was observed, so the rule that a
  directory listing is fresh when a lookup is stale was not exercised.
- **Open descriptors.** A descriptor one pod holds on a file the other pod
  deletes fails its next read with `ESTALE`. Only the client that unlinks a
  file it holds open keeps reading it. A descriptor fails its next read with
  `ESTALE` also when the other pod renames a new file over the path, with the
  same bytes or other ones; setting the file's times by path does not disturb
  it. An unlink takes about 5 ms (200 files with one `rm`: 931 ms at 4 KiB,
  1,076 ms at 1 MiB), and a directory `fsync` 3 ms.

The asset-bundle and imposter mounts are not deployed and are not measured.

### Shared asset-bundle and imposter mounts

`ASSET_BUNDLES_DIR` and `IMPOSTERS_DIR` each name an existing absolute
directory that the node opens and never creates. With one set, that mount is
the only disk copy of its data: the matching pod-local store is not created,
and a pod keeps fetched bodies in memory only. PostgreSQL holds the
authoritative record of every key: a row of `ops.file_publications` per file
(namespace `asset-bundles` or `imposters`) and a row of
`ops.asset_bundle_manifests` per manifest. The statements, indexes and
workloads are in [DATABASE.md](../../DATABASE.md), "File publication ledger
workload", "Asset-bundle manifests workload", "Imposter bake queue workload"
and "Asset-bundle conversion queue". The tables and their sequences arrive
through the additive object pass.
[Ledger and store](../../services/catalyst/explore/src/publication.rs) ·
[Manifest rows](../../services/catalyst/explore/src/publication/manifests.rs) ·
[Asset-bundle route](../../services/catalyst/explore/src/api/ab_cdn.rs) ·
[Imposter routes](../../services/catalyst/explore/src/imposters/mod.rs) ·
[Realm table](../../services/catalyst/explore/src/imposters/key.rs) ·
[Bake rows](../../services/catalyst/explore/src/imposters/bake_rows.rs) ·
[Conversion results](../../services/catalyst/src/abgen/cdn.rs)

A key is a relative path of at most 1,024 bytes whose segments are at most 255
bytes and never start with a dot, so no key names `.staging/`. The store
resolves a key segment by segment beneath its root and refuses a segment that
is a symbolic link. Reads go through the store's read calls, which change
nothing on the mount: no modification time is touched and no file is evicted,
moved or removed on a read.

#### Keys and their records

`/ab-cdn` admits three key families, `v<n>/…`, `LOD/…` and `manifest/…`, and
refuses a path with `%`, `?`, `#`, a backslash or a control character.
`<entityId>` and `<sceneId>` are content ids (CIDv0 or lowercase base32 CIDv1).

| Key on the asset-bundle mount | Authoritative record | Who writes | Precondition for a write | What removes it |
| --- | --- | --- | --- | --- |
| `v<n>/<entityId>/<file>`: a wearable or emote bundle, or a scene source | File and its `ops.file_publications` row | A request's read-through; a manifest's completion | The node holds the entity; a source answers 2xx with an uncompressed body of the announced length; the entity is not on the denylist right before the placement, and a file placed as the denial arrives is retired again | A request while the entity is on the content denylist; the holding sweep |
| `LOD/…/<sceneId>_…` | File and row | A request's read-through | The node holds the scene; same body checks | Same two |
| `v<n>/assets/<file>`: a scene bundle, which entities can share | File and row | A manifest's completion only | A successful manifest of a held entity lists the file; the write holds the file's row `FOR SHARE` until the manifest, which records it in `assets`, commits | A denial that retires a manifest listing it, once no live manifest lists it |
| `manifest/<entityId>_<platform>.json`, platform one of `mac`, `windows`, `webgl`, `linux`, `android`, `ios` | Row of `ops.asset_bundle_manifests`; never a file | A manifest's completion, run by the route or by the conversion job | The node holds the entity; the manifest reports success (`exitCode` 0 or 12, a version lane, a non-empty list of plain file names) and is at most 4 MiB; every listed file is on the mount; right before the write the node still holds the entity (read anew) and the entity is not on the denylist; the row's generation is the one read before the fetch | The same two paths leave a tombstone, deleted 7 days later |
| Any other admitted key: `v<n>/<cid>_<platform>`, `LOD/lod-reuse/…`, a `LOD/…` key that names no content id, any other `manifest/…` key | None | Nobody: served from the sources and the pod's memory | | |

| Key on the imposter mount | Authoritative record | Who writes | Precondition for a write | What removes it |
| --- | --- | --- | --- | --- |
| `realms/<name>/<level>/<x>,<y>.<crc>.zip`: level 0 to 5, coordinates multiples of `2^level`, a non-zero CRC, `<name>` a canonical name of the realm table | File and its `ops.file_publications` row | The upstream read-through, under the upstream realm's name and only for a tile inside the bake bounds; the bake lease holder's harvest, under the bake realm; `catalyst bvimposters seed --realm` | The realm is in the table; the archive matches its key (its spec names the requested CRC) and carries its spec member | Nothing |
| `realms/<spelling, percent-encoded>/…`: a directory named after a configured spelling or its about URL | File | Nobody: read after `realms/<name>/`, never written | | Nothing |

What a reader does in each state:

| State | Bundle, entity file or `LOD/…` key | Imposter tile | Manifest |
| --- | --- | --- | --- |
| Row and file (manifest: live row) | Serves the file. It reads no row, asks no source and does not ask whether the entity is held. | Reads the archive and verifies it against its key on every read, then serves it. An archive that fails is treated as absent and left in place; the next verified publication of the key replaces it. | See [Manifests](#manifests). |
| Row, no file | A miss: the sources are asked. A request for a held entity's `v<n>/<entityId>/…` or `LOD/…` key publishes the fetched body again and refills the file, with an error logged when its bytes differ from the row's. A `v<n>/assets/…` bundle is served from the sources and refilled only by a manifest's completion. | A miss: a request of the upstream's realm fetches and refills; any other realm answers 404, and the bake realm queues a bake. | Not applicable. |
| A file that could not be read (an I/O fault, a link in its place) | Not a miss: the sources are asked and a found body is served; when none has the key the answer is 503 with `no-store`, and no miss is remembered. | Not a miss: a request of the upstream's realm asks the upstream and serves a verified archive; otherwise 503 with `no-store`. No bake is queued. | Not applicable. |
| File, no row | Serves the file. The next publication of the key writes the row: identical bytes are kept, other bytes are a conflict and the row adopts the file. The holding sweep walks rows and does not see it; a denylist request removes it. | Serves the archive if it verifies. The next publication adopts it if it passes the check and replaces it otherwise. | A `manifest/…` file on a mount is never read. |
| Tombstone | None exists: a retirement deletes the row. | None exists. | Read as no row. A write offered with the tombstone's generation stores the manifest again; one offered with an earlier generation is refused. |

A request for any key that names an entity on the content denylist answers 404
before any of the above.

#### Publishing and retiring a file

Every writer (a read-through, a manifest's completion, a bake harvest, a seed)
uses one path:

1. Admission. A store runs at most 16 publications holding at most 512 MiB of
   bodies; a further one waits before it stages anything.
2. Stage. The bytes go to a unique file under the mount's `.staging/`
   directory and are synced.
3. Read, outside any transaction: the key's row, then a hash of the file at
   the key with its inode, size and modification time. When the row records
   bytes and the file looks missing, the key's directory is listed, and a
   listed file starts the attempt again instead of being refilled over.
4. Hold. Under one of 4 writer permits and in one transaction, the writer
   reserves the row and locks it `FOR UPDATE`, waiting at most 30 s. It goes on
   only while the row's generation is the one read and the reopened file shows
   the same inode, size and modification time. Otherwise it releases the row
   and starts again from step 3, at most 3 attempts before the publication
   fails as busy.
5. Decide on what was hashed:

   | Found at the key | Outcome |
   | --- | --- |
   | No file | The offered bytes are placed |
   | The offered bytes | Kept; the row is written if it said otherwise |
   | Other bytes that match the row, or have no row, and pass the key's check | Conflict: the file stays and a missing row adopts it |
   | Bytes that differ from the row or fail the key's check | Replaced by the offered bytes |

   An imposter archive's check is the verification against its key. Bundles
   and entity files have no check, so any unrecorded file is adopted.
6. Place. The writer writes the digest, size and a new generation (drawn from
   the sequence `ops.file_publication_generation`, so a value never returns)
   into the row, asks its session whether the hold is still kept, renames the
   staged file over the key, syncs the directory and commits. It renames
   nothing when the hold is older than 120 s or more than 15 minutes have
   passed since it staged. A rename that reports failure is checked: a target
   holding exactly the offered bytes commits, anything else rolls back. A
   failed directory sync rolls back.
7. The staged file is removed whatever the outcome.

A retirement takes a writer permit and the key's hold, looks the file up
(listing the directory when the lookup misses), asks its session whether the
hold is still kept, removes the file, syncs the directory and deletes the row.
A hold older than 120 s removes nothing. Each publication and retirement runs
in a task of its own, so a caller that goes away does not end it half way.

A writer that renamed and failed to commit leaves a file that differs from its
row or has none, and a retirement that failed after its removal leaves a row
with no file. The state table above says what readers do meanwhile, and the
next publication or retirement of the key repairs either.

A read-through reads the whole body into memory, answers its client with it
and publishes it afterwards in a task of its own. Before it serves a fetched
body it reads the key's row: when the row records other bytes, the published
file (for an archive, once it verifies) is served instead. When that file
could not be read, the answer is 503 with `no-store`: a fetched body never
stands in for recorded bytes. Only a file that is not there, or an archive
that fails its check and awaits its repair, leaves the fetched body. A ledger
that cannot be read leaves the fetched body, which is then served and not
kept.

A read tells a file that is not there from one it could not read. A read that
fails with `ESTALE` opens the key once more: a key retired meanwhile then
reads absent and a replaced one reads its new file. A published file that
still could not be read is not a miss: the sources are asked, and when none
has the key the answer is 503, a miss is not remembered, and an imposter tile
queues no bake. A publication whose hash or reopen of the key's file meets
`ESTALE`, or finds the file gone part way, starts its attempt again, within
the same three attempts as a changed generation. A route keeps at most 16 fetched bodies of at most
512 MiB in all at once; a body fetched past either bound is served and not
kept.

Each pod removes regular files directly under `.staging/` that are older than
24 hours, when it opens the store and every hour (`ab-cdn-staging-sweep`,
`imposters-staging-sweep`). A live writer's staged file is never older than 15
minutes.

#### Manifests

A manifest is the one key family its producer rewrites in place, so it is a
row and never a file. A writer reads the row's generation before it fetches
the manifest, tombstone included, and stores the body in one statement that
writes only while the row still holds that generation, or does not exist when
none was read. A retirement or another writer's body in between moves the
generation and refuses the write on every replica. Of two writers at one
generation exactly one writes, and a row that already holds the same bytes is
left unwritten. Writers are ordered by generation alone: the `revision` column
is reserved and nothing reads it.

A completion asks the in-memory content denylist before each listed file is
fetched, before and after the file is placed, and right before the manifest's
statement; it reads the holding anew, not from the pod's kept answer, right
before that statement. A denied entity, an entity no longer held or a holding
that cannot be read writes no row. A file of the entity's own lane
(`v<n>/<entityId>/…`) placed as the denial arrived is retired again, and so
is a shared `v<n>/assets/…` bundle placed for it that no live manifest lists.

A manifest row lists its shared bundles (`assets`: `<version>/assets/<file>`
for every file it lists). The write runs in one transaction that first locks
`FOR SHARE` the ledger rows of the bundles the completion relied on (those it
published or found published); a row missing stores nothing. A bundle the
mount holds with no row is published again, which records it, and the write is
tried once more; one a retirement removed since is published again by the next
completion. A completion that offers the bytes and list the row already holds
at the generation read is kept with one read and takes no lock. Every write
sets the list, so a live row has none only when written outside the node (by
hand). Such a row counts as listing every bundle, so no denial's bundle is
retired while one stands; the hourly holding sweep fills each from its body
by the rule a write applies, only while the row keeps the generation read, in batches of 100
rows and 8 MiB. A body that does not parse keeps its row without a list,
logged as an error and reported by the pass. A tombstone retired before it had
a list never gets one: its body is gone.

A stored body is read with its `sha256`. A body that does not hash to its
row's digest, or that no longer reads as a successful manifest, is logged as
an error and not served.

On one pod, the requests for a manifest with no fresh memory copy share one
turn per key. The first request starts the turn in a task of its own, which
reads the row's generation and asks the sources; the turn runs to its end
whether or not that request stays. Every request for the key meanwhile is
answered what the turn ended with: its body (also one too large for the pod's
memory copy), its miss or its failure. A request that joins a running turn
waits at most 30 s, and a turn keeps at most 256 requests waiting; past either
bound the answer is 503. A failed turn is not remembered: the next request
starts a new one. The content denylist is asked before the wait and again
after it. The same turns apply to every `manifest/…` and `LOD/lod-reuse/…`
key.

A manifest key the sources answer 404 or 403 for while no stored row answers
is remembered as gone for 60 s on that pod (at most 65,536 keys). Requests in
that time ask no source; each still reads the row by its key, so a manifest
the conversion job or another pod stores meanwhile is served and the note is
dropped. Only a key of the manifest shape (`manifest/<contentId>_<platform>.json`,
at most 128 bytes) is remembered: any other `manifest/…` key and every
`LOD/lod-reuse/…` key asks the sources each time. A source failure is never
remembered, and neither is a gone answer beside a table read that failed or
timed out.

A retirement turns a live row into a tombstone (no body, `retired_at` set,
a new generation) and leaves a tombstone or a missing row alone. A key with no
row gets no tombstone. Tombstones are deleted 7 days after their retirement by
the hourly `ab-cdn-staging-sweep` job on each pod.

One pod runs at most 4 manifest completions at once. Past that bound, and
whenever the row's generation cannot be read within 5 s, the manifest is
served and not stored, and a request past the memory lifetime tries again.

What serves a request for a manifest, in order:

| Condition | Answer |
| --- | --- |
| The entity is on the content denylist | 404 |
| The pod's memory copy is younger than 60 s | The memory copy; no source and no row is read |
| The pod remembered the key as gone less than 60 s ago | The row's body when a live row verifies now (the note is dropped); otherwise 404. No source is read. |
| Another request's turn for the key is running | That turn's answer; 503 after 30 s of waiting or when 256 requests already wait |
| A source answers 2xx | The fetched body. For a held entity's successful manifest, the completion runs afterwards in the background. |
| The upstream answers 404 or 403, and the conversion results fail, give no headers within 10 s or have no free slot within 10 s | The row's body; else the pod's memory copy at any age; else 404, and for 10 s this pod asks neither source for the key again (not the 60 s of a gone key) |
| The upstream answers 404 or 403, and the conversion results do too or are not set | The row's body when the row is live, hashes to its `sha256` and still reads as a successful manifest; otherwise 404, remembered for 60 s unless the table read failed. The pod's memory copy is dropped. |
| A source fails or times out | The row's body; else the pod's memory copy at any age; else 502 |
| No upstream is configured, and the conversion results answer 404 or 403 or are not set | The row's body; else the pod's memory copy at any age; else 404 |
| The database is down and a source answers 2xx | The fetched body; nothing is stored |
| The database is down and a source fails | The pod's memory copy at any age; else 502 |
| The database is down and the upstream answers 404 or 403 | 404 |

A row read that takes longer than 5 s counts as the database being down. A
`manifest/…` or `LOD/lod-reuse/…` key answers `Cache-Control: private,
max-age=0, no-cache`; every other key answers `public, max-age=31536000,
immutable`.

#### Sources

- **Order.** The upstream (`ABGEN_UPSTREAM_AB_CDN`) is asked first. When it
  answers 404 or 403, or is unset, the conversion results (`ABGEN_RESULT_CDN`,
  when set) are asked next. An upstream failure is returned without asking the
  results. The results reads take 8 slots of their own, never one of the
  upstream's 16, wait at most 10 s for one, and wait at most 10 s for their
  answer's headers (the body keeps the 120 s read timeout), so a results CDN
  that does not answer never holds the upstream's slots. A key gone upstream
  whose results read fails answers 404 (a miss, not a 502), which the pod
  repeats for 10 s without asking either source, for keys of at most 128
  bytes; the first such failure in a minute is logged at warn. With no
  upstream, a results failure is the answer (502).
- **Identity encoding.** Every read of either source sends `Accept-Encoding:
  identity`. A 2xx body with another `Content-Encoding`, or whose length
  differs from its `Content-Length`, is a failed read: it is neither served
  nor stored, since stored bytes are served under the node's own headers. The
  imposter upstream read sends no such header; the archive verification is its
  check.
- **`AB_CDN_STORE_ON_REQUEST`** (default `true`). With `false`, a request
  writes neither the mount nor a manifest row and retires nothing: the route
  serves what is stored and passes the rest through from the sources. The
  conversion job is then the only publisher. A denied key still answers 404.
- **The conversion job as a publisher.** The leased `abgen-conversion` job runs
  only when `ABGEN_LAMBDA_FUNCTION` is set, which also requires
  `ABGEN_RESULT_CDN` and `PUBLIC_URL`; it publishes only when
  `ASSET_BUNDLES_DIR` is set. After it has verified a conversion's manifests at
  `ABGEN_RESULT_CDN`, it publishes one entity at a time: it asks the denylist
  and the holding rule when the entity's turn comes and skips an entity that is
  not held or whose holding cannot be read, reads each manifest row's
  generation, reads the manifest again, and runs the same completion as the
  route, with the listed files read from `ABGEN_RESULT_CDN`. The completion
  asks both again right before each manifest's write, so an entity that stops
  being held while its files are fetched gets no later manifest. One entity's
  publication is cut 10 minutes after its turn starts. The job retries
  nothing: a manifest it did not store is stored by a later request, when
  request storing is on.

#### Removal

A stored key is removed only from the node's own facts. No answer of a source
removes anything: a stored file is not asked about, and a manifest that every
source answers 404 or 403 for is served from its row.

- **The content denylist, on a request.** A key that names an entity on the
  node's in-memory content denylist (the operator's and the remote lists)
  answers 404, with or without `ASSET_BUNDLES_DIR` (without it, a copy in
  the pod-local cache is dropped and no source is asked), and the request
  retires its stored copy: a file through the ledger when the pod sees the
  file or its row records bytes, at most one attempt per key and pod a
  minute (65,536 keys remembered), a manifest by its tombstone statement. A
  pod that retired a row does not run the statement again for that key for a
  minute; one that found no live row runs
  it again on the next request, so a manifest written by a completion that was
  in flight is retired by the next request for it.
- **A denied entity's shared bundles.** A denial's retirement of a manifest
  (on a request, or by the sweep for an entity on `content.denylist`) keeps
  the tombstone's list and retires each listed bundle that no live manifest
  lists, decided in SQL (the GIN index on live rows' `assets`). The bundle
  is retired through the ledger, and under its row's hold (`FOR UPDATE`) the
  same question is asked again; a live manifest that lists it keeps it.
  Since a manifest's write holds the bundle's row `FOR SHARE` until it
  commits, the two are ordered on every replica: a manifest written first is
  seen under the hold, and one written after finds the row gone and stores
  nothing. A completion that publishes the bundle again after its retirement
  is caught by the sweep's last leg. A completion that stores no manifest
  and finds its entity denied when it ends retires again each shared bundle
  it published that no live manifest lists (under the same hold), since no
  row will list it for a denial to find; one that ends for another reason (a
  listed file unavailable, the entity no longer held, the row overtaken)
  leaves its bundles, shared and cacheable, and the next completion that
  stores the manifest lists them. A bundle such a completion placed for an
  entity that is denied later, with no manifest ever stored, is not found. A manifest retired because its entity
  is not held drops its list: an entity merely not held keeps its shared
  bundles, also when it is denied later. Memory copies on other pods are not
  reached: a pod serves a retired bundle from memory until it is evicted,
  and a later request streams it from the sources, since a bundle's key
  names no entity. Denial stops a shared bundle being stored, not served.
- **The holding sweep.** The leased job `ab-cdn-holding-sweep` runs every hour
  (first pass one interval after start, up to 5 minutes of jitter) on one
  replica.
  - *Guard.* It retires nothing unless the content sync is complete (state
    `Syncing`, on a node that is no unsynced copy of a peer) and
    `content.deployments` holds a live row. The live-row condition is also
    part of the manifest statement and of each batch's holding read, and the
    guard is asked again before each batch of files. A wiped, restoring or
    bootstrapping catalogue therefore removes nothing.
  - *Worlds guard.* An entity absent from the worlds catalogue counts as not
    held only while `worlds.world_scenes` holds a row and no `scenes` row of
    `worlds.mirror_passes` is incomplete (`pass_completed_at` null or `cursor`
    set). The guard is asked before the pass and is part of both statements.
    While it fails, an entity in neither catalogue is unknown and keeps its
    keys, and only entities on the denylist are retired. A node with no world
    scene therefore never retires an entity for not being held. Such a pass
    counts the manifests and files it left for that reason, logs one warning
    with the counts and the reason (`no world scene` or `incomplete worlds
    mirror pass`) and reports both in the job's progress line.
  - *Holding has three answers.* Held: a live `content.deployments` row, or a
    `worlds.world_scenes` row of a world with no `blocked_since`, and no
    `content.denylist` row. Not held: not held by that rule, and either on
    `content.denylist` or absent while the worlds guard passes. Unknown: any
    other entity not held, and a read that fails or takes longer than 5 s.
    Only a definite "not held" retires; a read that fails ends the pass with
    nothing more retired.
  - *What it retires.* The manifests of entities definitely not held, in one
    statement that reads the operator's `content.denylist` (a manifest of an
    entity only a remote list names is retired by a request for it), then the
    `v<n>/<entityId>/…` and `LOD/…` files of entities definitely not held or
    named by the in-memory denylist, found by walking the `asset-bundles` rows
    in key order, 1,000 a statement. No index serves
    `ops.asset_bundle_manifests` by `entity_id`: the manifest statement reads
    the live rows in key order. Shared `v<n>/assets/…` bundles and keys that name no entity are
    skipped by that walk. A last leg reads the denied manifests' tombstones
    that keep a list, 1,000 a statement in key order, and retires each listed
    bundle no live manifest lists, every pass while the tombstones are kept
    (7 days).
  - *Cap.* A pass retires at most 1,000 keys, manifests and files together,
    logs when it stops there, and the next pass goes on.

A retired key is not a 404: the next request is served from the sources as a
key of an entity not held.

#### Imposter realms

With `IMPOSTERS_DIR`, a request's realm is resolved through the realm table
before anything else.

- **The table.** `BVIMPOSTERS_REALMS` is `name=spelling[,spelling…];name=…`,
  the same on every replica. A name matches `[a-z0-9][a-z0-9_-]{0,62}` and is
  the realm's directory, bake-queue key and failure key. At most 16 realms and
  16 spellings of one realm.
- **Spellings.** A request names a realm by its name or by a configured
  spelling, as `<realm>`, `<realm>/` or `<realm>/about`, in any case of scheme
  and host and with or without the default port.
- **Implicit `main`.** Every address under `PUBLIC_URL` at which the node
  itself answers the main realm's about document joins the realm `main`:
  `<PUBLIC_URL>` (its `/about`), `<PUBLIC_URL>/main` (the gateway's alias),
  `<PUBLIC_URL>/realm-provider-ea/main` and `<PUBLIC_URL>/realm-provider-ea`
  (the realm provider's `/main`, `/main/about` and `/about`). The web client
  names Genesis as `<origin>/realm-provider-ea/main/about`, so a node with
  `PUBLIC_URL` and no `BVIMPOSTERS_REALMS` answers it. Those addresses are one
  realm: when an entry names one of them, the others join that entry's realm
  instead of `main`, and when entries put them under several realms the
  unnamed ones join none (a startup warning). When an upstream is configured,
  `BVIMPOSTERS_UPSTREAM_REALM` joins `main` too unless an entry names it. A
  table in which `main` is another realm's spelling is refused when an
  implicit spelling would have to join `main`.
- **Unknown realm.** A realm the table does not name, a world unless an
  entry spells it, is served as a node without `IMPOSTERS_DIR` serves any
  realm: the archive is read through to the upstream by tile and crc (under
  the upstream's realm key) with the same headers, `x-bvi-source: cdn`
  included (`store` from memory), and its spec is a 404. It reads no
  publication and no row, writes nothing to the mount or the ledger, queues
  no bake and publishes nothing. It has a supply of its own, keyed by tile
  and crc like the upstream: a memory copy (the bound of
  `BVIMPOSTERS_MEM_CACHE_BYTES`), one fetch per key at a time, a miss
  remembered for a minute, and 2 upstream slots apart from the 8 of the
  table's realms, which a request waits for at most 5 s before it answers
  503. That memory is not the upstream realm's, so a request of the
  upstream's realm still fetches and publishes a tile an unknown realm read.
  Without an upstream it is a 404.
- **Reads.** A known realm is answered from its own archive: `realms/<name>/`
  first, then the read-only directories named after its configured spellings.
  No other realm's archive stands in. The upstream and the pod's memory cache
  are keyed without a realm, so among the table's realms they answer only
  requests of the upstream's realm. `If-None-Match` answers 304 only for a
  tile served to the request's realm; for a realm the table does not name, a
  tag naming the crc answers 304 before any read, as without
  `IMPOSTERS_DIR`.
- **Writes** go only to `realms/<name>/`: the upstream under its realm's name,
  a bake under `BVIMPOSTERS_BAKE_REALM`, a seed under the realm that `--realm`
  names by name or spelling.
- **`BVIMPOSTERS_BAKE_REALM`** names the one realm whose misses queue a bake.
  The harvest publishes under it only the archives the renderer wrote for the
  realm it loads (`BVIMPOSTERS_IMPOST_SERVER`), and drops any other directory.
- **Startup refuses** an invalid table, a bake realm that is not in it, a
  baker without a bake realm or without `IMPOSTER_BAKES_DIR`, an
  `IMPOSTER_BAKES_DIR` that overlaps `IMPOSTERS_DIR`, and a
  `BVIMPOSTERS_IMPOST_SERVER` whose about URL names no directory. An empty
  table starts with a warning and answers 404 to every request.
- **Startup warns** about `realms/*` directories under `IMPOSTERS_DIR` that no
  entry of the table reads (one warning naming up to 20 of them, with the
  count of the rest): their archives are never served. It also warns when a
  replica configured to bake stands fleet jobs down
  (`FLEET_JOBS_ENABLED=false`), since it never takes the `imposters-bake`
  lease.

#### Imposter bake queue

With `IMPOSTERS_DIR`, the bake queue is the table `ops.imposter_bakes`, one row
per realm and tile, in state `queued`, `baking` or `resting`.

| Step | Rule |
| --- | --- |
| Class | Before it asks, the replica reads from `ops.file_publications` whether an archive of the tile is published under any crc in any of the realm's directories (one index probe each, at most 8 reads at once per replica and one per tile, each cut at 2 s; a miss past either asks nothing and its next miss asks again). Nothing removes an archive, so a tile read as published is remembered (at most 100,000 per replica) and not read again. A tile with one is a rebake, one without is never baked. Nothing in the request chooses the class; it is stored in the row's `rebake`. |
| Enqueue | Any replica with the bake realm queues a missed tile of that realm inside the bake bounds. The enqueue runs detached from the request, bounded at 10 s, so a miss never waits on the database. In one transaction it takes an advisory lock of the realm, reads the tile's own row, and inserts the row with its class, or sets a `resting` row past its time back to `queued` with this ask's class and its failures kept, only while fewer than `BVIMPOSTERS_BAKE_QUEUE_DEPTH` rows of that realm are `queued` or `baking` across the fleet: all open rows count for a rebake, only those that are not rebakes for a tile never baked. Queued rebakes therefore never keep a never-baked tile out, and at most twice the depth is open. |
| Enqueue answers | Queued. Present: the tile is `queued` or `baking`, and nothing changes. Resting: the replica does not ask for that tile again before its rest ends. Full: the realm's depth is taken. Busy: another replica holds the realm's lock; the enqueue is tried once more 50 to 250 ms later, then dropped, and the tile's next miss asks again. Only a full queue or an error makes a replica ask for nothing of that class for 5 s; the other answers hold back no other tile. The pause, the tiles asked and the 2 enqueue slots are kept per class on each replica. |
| Claim | The process with `BVIMPOSTERS_BAKE_ENABLED` that holds the `imposters-bake` lease takes the due `queued` row of the bake realm first in `ORDER BY rebake, queued_at, level, x, y` (tiles never baked before rebakes, oldest first within each; index `imposter_bakes_claim_idx`) with `FOR UPDATE SKIP LOCKED`, sets `claims` to the next value of the sequence `ops.imposter_bake_claims`, and sets `baking` with an expiry of the bake timeout plus 300 s. A `baking` row is never claimed. The baker bakes one tile at a time. |
| Outcome | Every later write of that bake carries `status = 'baking' AND claims = <the value drawn>`, so a write from an expired, reclaimed claim changes nothing, also on a row deleted and inserted again: a sequence value is never given twice. A write that fails is retried every 5 s until it is written, whatever the claim's expiry, and no other tile is claimed meanwhile. A baker that stops with the outcome unwritten tries once more. |
| Cancel | A lost lease or a shutdown interrupts only the render: the renderer's process group is killed and the tile is given back at once, uncounted. A harvest that has started runs to its end and its own outcome is written before the baker stops. The bake's directory is removed on every way out. |
| Failures and refusal | A bake that kept an archive rests the row for the cooldown with `failures = 0`. One that kept nothing because its archives could not be published or conflict with healthy published ones rests it with `failures` unchanged. Any other failed bake adds one to `failures` and rests the row for the cooldown, or for `BVIMPOSTERS_BAKE_QUARANTINE_SECS` once `failures` reaches `BVIMPOSTERS_BAKE_MAX_FAILURES`. An expired `baking` row is a dead baker and a counted failure, rested by the lease holder's reclaim. An outcome write that fails is retried every 5 s: through an outage for as long as it lasts, and after 5 refusals of the write itself once more without its error text, then left to the reclaim. A realm whose `/about` is not a 200 gives the tile back for 60 s, uncounted. |
| Row sweep | Every replica with the bake realm runs `imposters-bake-sweep` hourly: it deletes `resting` rows with no failures whose time has passed, `resting` rows with failures 7 days past their time, `queued` rows with no failures an hour old, and `queued` rows with failures 7 days old, so a tile that keeps failing keeps its count while it waits (a realm's open rows stay held to twice its depth). It then sets a `baking` row an hour past its expiry back to `queued`, its failures kept: a running baker reclaims at the expiry itself, so such a row has no baker. A `baking` row is never deleted. |

The failure count, the cooldown and the refusal are in the row, so they survive
a restart and a change of lease holder. Every comparison uses the database
clock. Each bake works in a directory of its own under `IMPOSTER_BAKES_DIR`,
which is local to the baker, lies outside `IMPOSTERS_DIR` and is removed when
the bake ends.

A node without `IMPOSTERS_DIR` keeps its pod-local, evicting store with
realm-independent keys (`<level>/<x>,<y>.<crc>.zip`), its queue as marker files
(`bake/wanted`, `bake/inflight`), its bake failures in `quarantine.json` and
the `catalyst bvimposters quarantine` command. It resolves no realm and never
touches `ops.imposter_bakes`.

#### Parameters

| Parameter | Value | Held by |
| --- | --- | --- |
| Key length, segment length | 1,024 bytes, 255 bytes | `MAX_KEY_BYTES`, `MAX_SEGMENT_BYTES` |
| Publications a store admits at once | 16, holding 512 MiB | `QUEUED_MAX`, `QUEUED_MAX_BYTES` |
| Fetched bodies being kept at once, per route | 16, holding 512 MiB | `LANDING_MAX_BODIES`, `LANDING_MAX_BYTES` |
| Writer permits per store | 4 | `WRITERS` |
| Attempts before busy | 3 | `ATTEMPTS` |
| Writer deadline, from staging to rename | 15 minutes | `WRITER_DEADLINE` |
| Wait for another holder of a key | 30 s | `HOLD_LOCK_WAIT` |
| Hold age past which nothing is renamed or removed | 120 s | `HOLD_BUDGET` |
| Idle limit of a hold's transaction | 300 s | `HOLD_IDLE_LIMIT` |
| Staging max age, sweep interval | 24 hours, 1 hour | `STAGING_MAX_AGE`, `STAGING_SWEEP_INTERVAL` |
| Fetched bundle size bound, read timeout | 256 MiB, 120 s | `BODY_CAP`, `UPSTREAM_TIMEOUT` (asset bundles) |
| Asset-bundle source reads in flight, wait for a slot | 16, 10 s (then 503) | `UPSTREAM_IN_FLIGHT`, `UPSTREAM_SLOT_WAIT` |
| Manifest memory lifetime | 60 s | `REWRITTEN_KEY_LIFETIME` |
| Remembered gone manifest key, longest key remembered, entries per pod | 60 s, 128 bytes, 65,536 | `REWRITTEN_KEY_LIFETIME`, `GONE_KEY_BYTES`, `GONE_ENTRIES` |
| Wait for another request's turn of a cold `manifest/…` or `LOD/lod-reuse/…` key, requests one turn keeps waiting | 30 s, 256 (then 503) | `FLIGHT_WAIT`, `FLIGHT_WAITERS` |
| Remembered retirement of a denied manifest, entries per pod | 60 s, 65,536 | `REWRITTEN_KEY_LIFETIME`, `RETIRED_ENTRIES` |
| Retirement attempt of a denied file, per key and pod; entries | 60 s, 65,536 | `REWRITTEN_KEY_LIFETIME`, `RETIRED_ENTRIES` |
| Conversion-results reads in flight, wait for a slot, wait for an answer's headers | 8, 10 s, 10 s | `RESULT_IN_FLIGHT`, `UPSTREAM_SLOT_WAIT`, `RESULT_ANSWER_WAIT` |
| A key gone upstream whose results could not be asked: 404 without asking again, entries per pod | 10 s, 65,536 | `RESULTS_DOWN_MISS`, `GONE_ENTRIES` |
| Manifest size bound | 4 MiB | `MAX_MANIFEST_BYTES` and the table's check |
| Manifest tombstone retention | 7 days | `TOMBSTONE_RETENTION` |
| Manifest completions per pod | 4 | `MANIFEST_REFRESHES` |
| Wait of a manifest's write for the shared bundles' ledger rows | 5 s | `RELIED_LOCK_WAIT` |
| Holding answer lifetime, entries | 60 s, 65,536 | `HELD_TTL`, `HELD_ENTRIES` |
| Holding and manifest row read timeout | 5 s | `STORE_READ_TIMEOUT` |
| Holding sweep interval, jitter | 1 hour, up to 300 s | `HOLDING_SWEEP_INTERVAL`, the job's registration |
| Holding sweep cap per pass, rows per statement | 1,000, 1,000 | `HOLDING_SWEEP_CAP`, `HOLDING_SWEEP_BATCH` |
| Conversion publication deadline per entity | 10 minutes | `PUBLICATION_DEADLINE` |
| Request storing | on | `AB_CDN_STORE_ON_REQUEST` |
| Fetched archive size bound, read timeout | 64 MiB, 30 s | `UPSTREAM_BODY_CAP`, `UPSTREAM_TIMEOUT` (imposters) |
| Imposter upstream reads in flight | 8 | `UPSTREAM_CONCURRENCY` |
| Remembered source miss (404 or 403) | 60 s | `MISS_TTL` |
| Realms, spellings per realm, name length | 16, 16, 63 | `MAX_REALMS`, `MAX_SPELLINGS`, `MAX_NAME` |
| Bake queue depth, per realm across the fleet | 1 (1 or 2) | `BVIMPOSTERS_BAKE_QUEUE_DEPTH` |
| Bake timeout | 1,800 s | `BVIMPOSTERS_BAKE_TIMEOUT_SECS` |
| Claim expiry | bake timeout + 300 s | `HOLD_GRACE` |
| Cooldown after a bake | 600 s | `BAKE_COOLDOWN` |
| Failures before refusal, refusal time | 3, 86,400 s | `BVIMPOSTERS_BAKE_MAX_FAILURES`, `BVIMPOSTERS_BAKE_QUARANTINE_SECS` |
| Baker poll and outcome retry interval | 5 s | `POLL` |
| Outcome writes refused for a reason of their own before one write without the error text, then none | 5 | `SETTLE_ATTEMPTS` |
| Stored bake error text | 500 characters, control characters as spaces | `MAX_ERROR_CHARS` |
| Wait for a realm that is not ready | 60 s | `REALM_RETRY` |
| Enqueue: same tile, pause after a full queue or an error, in flight, timeout | 30 s, 5 s, 2, 10 s | `SAME_TILE_PAUSE`, `IDLE_PAUSE`, `ENQUEUES_IN_FLIGHT`, `ENQUEUE_TIMEOUT` |
| Enqueue: retry after a taken lock, tiles a replica remembers | once, 50 to 250 ms later; 10,000 | `busy_wait`, `MAX_ASKED` |
| Class reads per replica at once, timeout; tiles remembered as published | 8, 2 s; 100,000 | `CLASS_READS_IN_FLIGHT`, `CLASS_READ_TIMEOUT`, `MAX_KNOWN_PUBLISHED` |
| Claim fence | A sequence value, never given twice | `ops.imposter_bake_claims` |
| Bake row sweep interval, failed-row retention, queued-row retention, requeue of a `baking` row past its expiry | 1 hour, 7 days, 1 hour, 1 hour | `SWEEP_INTERVAL`, `FAILURE_RETENTION`, `QUEUED_RETENTION`, `BAKING_RETENTION` |
| Unread realm directories named at startup | 20 | `UNREAD_DIRS_LISTED` |
| Blob body read whole instead of pinned | at most 256 KiB | `INLINE_LIMIT` |
| Stream pin: row life, renewal interval, life a renewal requires; renewal cut by the server after, retried after | 5 minutes, 60 s, 30 s; 10 s, 15 s | `STREAM_LIFETIME`, `STREAM_RENEW_INTERVAL`, `STREAM_RENEW_MARGIN`, `StreamTiming` |
| Handoff pin window: fixed part, assumed slowest transfer, cap | 60 s, 64 KiB/s, 1 hour (a file of about 221 MiB); the row lives twice its window | `HANDOFF_WINDOW`, `HANDOFF_MIN_RATE`, `HANDOFF_MAX_WINDOW` |
| Wait for a pin: a body over the inline limit, a smaller file | 5 s, 1 s with the lock tried once | `BODY_PIN_WAIT`, `PIN_WAIT` |
| Pins one process takes at once; one hold of the exclusive store lock by any taker that unlinks: files at most, time spent | 8; 200, 250 ms from the lock's grant | `PIN_CONCURRENCY`, `UNLINK_BATCH`, `UNLINK_HOLD` |
| Expired-pin sweep: interval, rows a batch, batches a pass; index on `expires_at` | 10 minutes, 5,000, 20; none | `SWEEP_INTERVAL`, `SWEEP_BATCH`, `MAX_BATCHES` |
| Pin table fillfactor | 70 | `ops.blob_handoff_pins` in `schemas/60_ops.sql`; an existing table by the operator's `ALTER TABLE` (`DATABASE.md` "Blob handoff pins workload") |
| `Retry-After` of a store whose kept blob's age could not be restarted | 5 s | `REFRESH_RETRY_AFTER_SECS` |
| Exclusive store lock: tried every, up to (the collector's) | 10 ms doubling to 50 ms, 30 s | `EXCLUSIVE_RETRY`, `EXCLUSIVE_RETRY_MAX`, `STORE_LOCK_TIMEOUT` |
| Manifest list fill per statement: rows, bodies past the first row | 100, 8 MiB | `LIST_FILL_ROWS`, `LIST_FILL_BYTES` |

#### Threat model

**An unauthenticated requester** of `/ab-cdn` or the imposter route can cause:

- a read of a source, within the in-flight bounds above; on one pod the
  requests for one cold `manifest/…` or `LOD/lod-reuse/…` key share one read,
  which a requester that disconnects does not cancel or restart, at most 256
  requests wait for it, each at most 30 s, and a manifest key gone from the
  sources and the table is not asked of the sources again for 60 s (one
  primary-key read per request instead). A key that only resembles a manifest
  key, or a `LOD/lod-reuse/…` key, is never remembered, so it costs one source
  read per turn and no memory;
- a publication of a key of an entity the node holds, when a source answers
  2xx for it: `v<n>/<entityId>/<file>`, a `LOD/…` key of a held scene, and,
  through a held entity's successful manifest, the files it lists and its row.
  The requester chooses `<n>` and `<file>`, so the writes are bounded by what
  the sources serve for held entities, not by a quota;
- a publication of an imposter archive under the upstream's realm, for a tile
  inside the bake bounds that the upstream serves and that verifies;
- with an imposter upstream, a read of it for each request naming a realm
  the table does not name (every world): a tile inside the bake bounds whose
  crc tag the request does not carry and that this pod neither holds in
  memory nor remembers as missing (for a minute), once per tile and crc at
  a time, through 2 slots of their own, each read cut at 30 s and 64 MiB and
  verified before it is served. A flood of such reads holds only those 2
  slots, its requests past 5 s of waiting answer 503, and the upstream
  realm's misses keep their 8 slots; it writes nothing durable and queues no
  bake;
- a bake row for a tile of the bake realm, within that realm's depth across
  the fleet and the per-replica enqueue limits. A flood of requests for
  random crcs of published tiles queues only rebakes, which the published
  state decides, not the request: they fill the rebake class alone, and a
  never-baked tile is still queued and claimed before them, after at most
  the bake in progress. Each published tile costs one class read per
  replica until a restart (at most 100,000 remembered), so repeating the
  flood reads nothing. A requester that
  spreads first misses over many published tiles not yet read can hold a
  replica's 8 class reads at the moment of a never-baked tile's miss, which
  drops that ask until the tile's next miss; it can do so only once per
  published tile.

It cannot cause a write for an entity the node does not hold or for a realm
the table does not name, a key outside the shapes above, a replacement of a
healthy published file, or a removal. A request removes a stored key only when
the node's own denylist names its entity.

**A compromised or wrong upstream** (either asset-bundle source, or the
imposter upstream) can:

- serve any bytes for a key that is not stored;
- be the first writer of a key of a held entity. Bundles and entity files are
  recorded as served, with no check of their content. A file under an entity's
  own keys stays until the entity is denied or no longer held. A shared
  `v<n>/assets/…` bundle, which other entities' manifests then find already on
  the mount, stays until every manifest that lists it is denied;
- replace a held entity's manifest row with another successful manifest whose
  listed files it serves;
- publish an imposter archive that matches its key. The archive check is a
  consistency check, not authentication, and nothing removes an archive.

It cannot replace a healthy published file (the published copy is served and a
conflict is logged), remove a stored key or a manifest row by answering 404,
403 or an error, or make the node store a compressed body, a body of another
length than announced, or one past the size bounds.

**A replica with stale memory:**

| Stale state | Effect | For how long |
| --- | --- | --- |
| Holding answer "held" for an entity the node stopped holding | Can publish that entity's files once more. A manifest's write reads the holding anew and is refused. | 60 s; the next hourly sweep retires them |
| Denylist answer read before a fetch that outlasts a denial | None for the checked writes: the denylist is asked again around each file's placement and right before a manifest's write, the write statement itself reads `content.denylist`, and a row written as the in-memory list learns a denial is retired at once. A denial on `content.denylist` committed while the statement runs, outside its snapshot, can still leave a live row, as can a remote-list denial the pod learns after that last check: never served, and retired by the sweep (operator list) or the next request for the key (remote list). A file write past its last check can still land; it is never served while the entity is denied. | Until the next request for the key or the next sweep |
| Remembered gone `manifest/…` or `LOD/lod-reuse/…` key | Answers 404 for a key stored or published elsewhere since | 60 s |
| Manifest memory copy | Serves the earlier manifest | 60 s while a source or the row answers; any age while the sources fail and no row can be read |
| Manifest generation read before another replica's retirement or write | Its write is refused by the statement | No window |
| Ledger row read before another writer's commit | Detected under the hold by the generation; the attempt restarts | No window |
| Memory copy of a file another replica retired | Served from memory, unless the entity is on the denylist, which is checked first | Until the copy leaves the pod's bounded memory cache or the pod restarts; no age bound |
| Memory copy of a denied entity's shared bundle | Served from memory: a bundle's key names no entity, so no denylist check applies; once evicted, it is streamed from the sources | Until the copy leaves the pod's bounded memory cache; then for as long as a source serves it |
| Remembered upstream miss | Answers 404 for a key the upstream now has | 60 s |
| Another `BVIMPOSTERS_REALMS`, bake realm or queue depth than the fleet's | Resolves realms or counts the depth differently; rows queued under another bake realm fill that realm's depth and are never claimed by this baker | Until its configuration is corrected; the node does not compare replicas |

**The renderer and the conversion function.**

- The imposter renderer is a child process of the baker. With
  `GENERATOR_CONFINEMENT=off`, the default, the node does not confine it: it
  runs with the node's own file access, which includes both shared mounts, and
  only its XDG directories, its timeout and its process group are set. With
  `GENERATOR_CONFINEMENT=strict` it may change files only beneath its job
  directory (Landlock); it can still read and execute anywhere, and its network
  access is not limited.
- Its output is trusted as far as the harvest goes: every archive under the
  renderer's own realm directory, at any level up to the claimed tile's, that
  verifies against its key is published under the bake realm. That is not only
  the claimed tile, and the check does not authenticate the content. It cannot
  replace a healthy published archive. The files it leaves are otherwise not
  trusted: the harvest follows no link (a realm or level directory that is a
  link is skipped, an archive is opened with `O_NOFOLLOW` and `O_NONBLOCK`),
  keeps only regular files of at most 64 MiB, the bound of an upstream
  archive, read from the descriptor and no further than that bound, and
  walks at most 4,096 entries a bake. A refused entry is logged and skipped,
  its siblings are still published, and a bake that keeps nothing because of
  refusals fails with that reason; a link to a device, a FIFO or a file as
  large as the volume neither exhausts memory nor blocks the harvest.
- The conversion function is external. Its results at `ABGEN_RESULT_CDN` are
  trusted exactly as a source is.
- Any process that can write a mount directly is trusted: a file with no row
  is served.

#### Acceptance tests

These tests exercise each rule. They run against a local filesystem; the ones
that use PostgreSQL run against a scratch database and are skipped without
`CATALYST_TEST_DATABASE_URL`; those of the asset-bundle route, the ledger
and the manifest rows fail instead of skipping under `GITHUB_ACTIONS`. Sub-rules that no test asserts are listed under
"Not yet verified".

| Rule | Tests |
| --- | --- |
| Admitted key shapes; no dot segment, link or over-long key | `object_keys_are_the_upstream_paths_of_the_three_families_and_refuse_the_rest`, `keys_refuse_dot_segments_and_escapes`, `keys_past_the_length_limits_or_malformed_are_refused`, `a_key_past_the_limits_is_refused_before_staging`, `links_inside_the_root_never_lead_outside_it`, `rejects_unaligned_tiles`, `rejects_crc_zero` |
| The root is never created | `a_relative_or_missing_root_is_refused_and_never_created` |
| Only keys of held entities are stored | `only_the_keys_of_held_entities_are_published_when_requested_alone`, `a_manifest_of_an_entity_not_held_is_served_not_published`, `keys_of_entities_not_held_and_lone_scene_bundles_are_streamed_and_never_written`, `an_anonymous_manifest_spray_writes_no_publication` |
| Holding is held, not held or unknown | `a_holding_is_held_not_held_or_unknown_and_unknown_is_asked_again`, `an_unknown_holding_serves_without_publishing_and_asks_again`, `entity_held_reads_the_content_and_worlds_catalogues` |
| One writer decides a key; a healthy file is never overwritten | `concurrent_conflicting_writers_never_overwrite_the_first`, `identical_bytes_converge_and_other_bytes_are_refused`, `the_postgres_ledger_serializes_and_records_publications`, `two_processes_publish_and_retire_one_tree_and_agree`, `parallel_requests_for_one_cold_key_on_both_replicas_publish_once`, `concurrent_cold_requests_on_both_processes_publish_once`, `concurrent_misses_across_pods_publish_once` |
| A changed generation restarts the attempt | `the_postgres_ledger_keeps_the_generation_contract`, `the_postgres_ledger_restarts_a_publication_racing_a_retirement`, `a_publication_that_read_the_row_before_a_retirement_starts_again`, `a_hold_that_waited_on_a_deleted_row_reserves_it_again` |
| Row with no file, file with no row, file differing from its row | `a_record_without_its_file_is_refilled`, `a_row_left_with_no_file_is_refilled_not_a_conflict`, `an_unrecorded_healthy_file_is_adopted`, `a_file_that_differs_from_its_record_is_replaced`, `the_postgres_ledger_recovers_a_commit_lost_after_its_rename`, `the_postgres_ledger_recovers_a_retirement_that_failed_after_its_unlink` |
| A failed rename is checked; a failed directory sync rolls back | `a_rename_reported_failed_with_its_bytes_placed_is_committed`, `a_rename_failing_over_other_bytes_leaves_them_and_their_row`, `a_failed_directory_sync_rolls_back_and_the_next_publication_records` |
| Lock wait, lost hold and writer deadline place nothing | `the_postgres_ledger_answers_busy_past_its_lock_wait`, `a_writer_whose_hold_was_lost_renames_and_removes_nothing`, `a_writer_past_its_deadline_for_a_permit_removes_its_staged_file`, `a_writer_past_its_deadline_for_the_hold_places_nothing`, `a_publication_past_its_deadline_changes_nothing` |
| A stale cached miss neither refills over nor hides a file | `a_stale_missing_view_never_refills_over_a_committed_publication`, `a_retirement_under_a_stale_miss_removes_the_listed_file`, `a_retirement_reaches_the_ledger_when_this_pod_misses_the_file` |
| Admission bounds and writer permits | `a_full_store_refuses_or_queues_publications`, `a_body_at_the_byte_bound_is_admitted_and_one_past_it_waits`, `a_retirement_waits_for_a_writer_permit` |
| A caller that goes away does not end a publication or retirement | `a_dropped_caller_does_not_abandon_its_publication`, `a_dropped_caller_does_not_abandon_its_retirement` |
| Staging exposes nothing and is swept | `an_interrupted_publication_exposes_nothing`, `the_staging_sweep_runs_as_a_named_periodic_job`, `the_periodic_sweep_removes_stale_files_whatever_the_ledger`, `a_staging_link_refuses_publications_and_the_store_still_opens` |
| A read changes nothing | `reads_never_change_the_store_and_a_repair_replaces_corrupt_bytes` |
| A file that could not be read is no miss: one more open on `ESTALE`, then 503, nothing remembered, no bake | `a_stale_read_is_tried_once_more_and_is_never_a_miss`, `a_read_that_fails_part_way_yields_no_bytes_and_no_digest`, `an_unreadable_published_file_is_no_miss_and_fails_its_publication`, `an_unreadable_published_file_with_no_source_answers_503_not_a_miss`, `an_unreadable_published_tile_answers_503_and_queues_no_bake` |
| A fetched body never stands in for recorded bytes that could not be read | `a_conflicting_fetched_body_never_stands_in_for_an_unreadable_published_one`, `a_conflicting_upstream_archive_never_stands_in_for_an_unreadable_publication` |
| A file removed or replaced under a publication restarts the attempt | `a_file_gone_stale_under_a_publication_restarts_the_attempt`, `a_file_stale_under_every_attempt_is_busy_and_records_nothing`, `a_harvest_retries_a_publication_that_met_a_file_fault_once` |
| A listed file's presence is decided by an open | `an_open_sees_past_a_stale_lookup`, `a_refresh_fetches_a_listed_file_a_stale_lookup_reports` |
| A fetched body that conflicts with the row gives way to the published file | `a_fetched_body_conflicting_with_the_recorded_one_serves_the_published_copy`, `conflicting_bytes_for_an_immutable_key_serve_the_published_copy`, `conflicting_bytes_across_processes_serve_the_published_copy`, `a_conflicting_upstream_archive_serves_the_published_copy`, `a_digest_conflict_across_pods_serves_the_published_copy` |
| A ledger or mount outage serves and keeps nothing | `a_ledger_outage_serves_the_fetched_body_and_keeps_nothing`, `a_replica_without_its_ledger_serves_and_keeps_nothing`, `a_bundle_that_cannot_be_published_is_served_and_retried`, `an_upstream_zip_that_cannot_be_published_is_served_and_retried`, `an_outage_keeps_nothing_and_a_corrupt_archive_is_repaired` |
| The upstreams' SSRF guard admits a loopback stand-in only in a test build that asks for it (`CATALYST_TEST_LOOPBACK_UPSTREAMS`, `catalyst-explore/test-support`, refused by an optimized build) | `a_build_without_test_support_refuses_a_loopback_upstream`, `the_loopback_allowance_is_opt_in_and_literal_only`, `a_serve_not_asking_for_the_loopback_refuses_a_loopback_upstream`, `admitting_loopback_literals_passes_only_loopback_literals` |
| A file published on one replica is served by another | `a_held_entity_published_on_one_replica_is_served_by_the_other_from_the_mount`, `what_one_process_publishes_the_other_serves`, `a_tile_one_pod_publishes_every_pod_serves_in_every_spelling` |
| Manifests are written only at the generation read; tombstones | `the_postgres_manifests_keep_the_ordering_and_size_contracts_across_two_pools`, `of_two_writers_at_one_generation_exactly_one_writes`, `a_retirement_refuses_a_refresh_started_before_it`, `a_delayed_found_after_a_retirement_stores_nothing`, `a_retirement_on_one_replica_refuses_a_refresh_the_other_started_before_it` |
| What is stored as a manifest | `only_an_explicitly_successful_manifest_counts`, `a_stored_manifest_is_refreshed_only_by_a_verified_successor`, `a_manifest_past_the_stored_bound_is_served_and_not_stored`, `a_key_that_is_no_manifest_is_streamed_and_writes_no_row`, `a_refresh_whose_file_read_fails_stores_no_manifest`, `manifest_refreshes_are_bounded_per_pod_and_skipped_past_the_bound` |
| A write asks the denylist around each file and the holding right before the manifest | `a_first_publication_racing_a_denial_stores_nothing`, `a_file_placed_as_its_entity_is_denied_is_retired_again`, `an_entity_file_fetched_across_a_denial_is_not_published`, `a_holding_lost_during_a_publication_stores_no_later_manifest` |
| A stored manifest body is verified against its digest on read | `a_stored_body_that_differs_from_its_digest_is_not_read` |
| One turn per cold manifest and pod, which outlives its requests and answers every waiter, a failure and an oversized body included; waiter deadline and cap; the denylist asked again after the wait | `a_cold_manifest_is_fetched_once_though_its_first_request_leaves`, `a_failed_turn_answers_every_waiter_with_its_failure_after_one_fetch`, `a_body_too_large_to_keep_is_shared_with_the_waiters_of_its_turn`, `a_waiter_past_its_deadline_or_the_waiter_cap_answers_busy`, `a_waiter_whose_entity_is_denied_during_its_wait_answers_a_miss` |
| A gone manifest is remembered, its row still read; no other key is remembered | `a_manifest_gone_everywhere_is_remembered_as_a_miss_for_its_lifetime`, `a_manifest_stored_after_its_miss_was_noted_is_served_from_its_row`, `only_manifest_keys_are_remembered_as_gone` |
| What serves a manifest in each failure | `a_rewritten_key_asks_the_sources_again_past_its_lifetime`, `a_manifest_gone_from_every_source_is_served_from_its_row`, `a_database_outage_serves_from_the_sources_and_memory`, `a_stored_manifest_that_fails_its_check_is_never_served`, `a_held_manifest_completes_its_files_and_survives_an_origin_disabled_replacement`, `rewritten_keys_revalidate_and_bundles_are_immutable` |
| Source order, identity encoding, announced length | `a_manifest_only_on_the_conversion_results_is_served_and_kept`, `without_an_upstream_the_results_serve_and_retire_nothing`, `a_manifest_past_its_lifetime_asks_both_sources_and_a_404_retires_nothing`, `a_compressed_body_is_a_failed_read`, `a_body_of_another_length_than_announced_is_a_failed_read`, `bad_upstream_bodies_answer_502_and_keep_nothing` |
| Request storing off writes nothing | `with_request_storing_off_a_request_writes_nothing`, `a_replica_with_request_storing_off_serves_and_writes_nothing` |
| No answer of a source removes anything | `a_source_answering_gone_retires_nothing_and_the_stored_manifest_answers`, `a_published_lod_key_asks_no_source_and_a_gone_answer_retires_nothing`, `a_gone_manifest_of_an_entity_not_held_writes_nothing` |
| The denylist removes on request, with or without `ASSET_BUNDLES_DIR`; a denied file costs one retirement attempt per key and pod a minute | `without_publications_a_denied_entitys_keys_answer_404`, `a_denied_file_is_retired_once_per_interval_per_pod`, `a_denied_entity_retires_its_published_lod_and_manifest`, `a_denied_entity_files_answer_404_and_are_retired`, `an_entity_denied_after_publication_is_404_and_retired_on_both_replicas`, `a_denial_retires_on_both_processes`, `a_refresh_whose_entity_is_denied_meanwhile_stores_nothing`, `a_denied_manifest_written_after_a_request_is_retired_by_the_next` |
| A manifest's write statement refuses an entity on `content.denylist`; a row written as the in-memory list learns a denial is retired at once | `a_write_for_a_denied_entity_is_refused_by_its_statement`, `a_row_written_as_its_entity_is_denied_is_retired_at_once` |
| A results CDN that fails or does not answer turns a key gone upstream into a quick 404, remembered 10 s, and holds no upstream slot | `a_results_outage_answers_gone_keys_404_and_holds_no_upstream_slot`, `a_failed_results_read_after_gone_is_a_miss_and_without_upstream_a_failure` |
| A denial retires the shared bundles only its manifest listed, across replicas and races; not held keeps them | `a_denial_retires_the_shared_bundles_only_its_manifest_listed`, `the_postgres_sweep_retires_a_denied_manifests_unlisted_bundles`, `an_entity_denied_after_publication_is_404_and_retired_on_both_replicas`, `a_shared_bundle_a_manifest_written_meanwhile_relies_on_outlives_a_denial`, `a_manifest_write_after_a_retirement_of_its_shared_bundle_stores_nothing_until_republished`, `a_manifest_relying_on_an_unrecorded_shared_bundle_adopts_it_and_is_stored`, `a_retirement_refuses_a_refresh_started_before_it`, `the_holding_sweep_retires_what_is_not_held_and_leaves_shared_bundles`, `the_sweep_fills_missing_manifest_lists_before_a_denial_retires_bundles` |
| A refresh of the same bytes at the generation read takes no lock | `a_same_bytes_refresh_takes_no_lock` |
| The holding sweep: guard, worlds guard with its reason and counts, shared bundles left, cap, walk past one batch | `the_holding_sweep_retires_what_is_not_held_and_leaves_shared_bundles`, `the_holding_sweep_stops_at_its_cap_and_the_next_pass_goes_on`, `the_holding_sweep_on_postgres_guards_the_catalogue_and_retires_once`, `the_holding_sweep_retires_what_the_node_stopped_holding_and_a_source_404_nothing`, `the_holding_sweep_retires_for_both_processes`, `the_holding_sweep_retires_only_denied_entities_while_worlds_cannot_decide`, `the_holding_sweep_walks_the_ledger_past_one_batch` |
| The conversion job publishes through the same path | `a_converted_result_is_published_with_its_files`, `a_result_denied_during_its_publication_is_not_published`, `a_result_whose_holding_cannot_be_read_is_not_published`, `a_holding_lost_during_a_publication_stores_no_later_manifest`, `a_result_retired_during_its_publication_stays_retired`, `a_result_with_a_listed_file_unavailable_publishes_no_manifest`, `a_result_file_cut_short_oversized_or_compressed_is_not_published`, `a_stalled_result_publication_is_cut_and_the_next_entity_publishes` |
| Realm table: names, spellings, implicit `main`, startup checks and the unread-directory warning | `a_request_resolves_by_name_or_by_any_form_of_a_configured_spelling`, `the_implicit_spellings_join_main_unless_an_entry_names_them`, `the_realm_a_client_of_this_node_names_resolves_to_main`, `the_realm_the_web_client_names_resolves_without_a_realm_table`, `an_invalid_table_is_refused`, `the_realm_table_is_checked_at_startup`, `settings_resolve_defaults_and_require_a_realm_to_bake`, `a_realm_with_no_publication_directory_is_refused_at_startup`, `publication_directories_stay_apart_from_bakes`, `unread_realm_directories_are_listed_bounded` |
| An unknown realm is read through to the upstream and keeps, bakes and publishes nothing durable; without an upstream it is a 404 | `an_unknown_realm_is_read_through_and_keeps_nothing`, `an_unknown_realm_without_an_upstream_is_a_404`, `an_unknown_realm_leaves_no_file_and_no_ledger_row`, `the_realm_the_web_client_names_resolves_without_a_realm_table` |
| An unknown realm's tile is fetched once per key at a time and its miss asked once per minute; its own 2 slots leave the upstream realm's misses served, and a request past its 5 s wait answers 503 | `unknown_realm_requests_for_a_tile_fetch_it_once`, `held_unknown_realm_slots_leave_the_upstream_realm_served` |
| Reads: own directory, then read-only spelling directories; no other realm stands in | `a_realm_reads_its_own_directory_then_those_of_its_spellings`, `a_legacy_directory_of_a_configured_spelling_is_still_read`, `an_archive_under_a_configured_spellings_directory_is_still_read`, `a_realm_without_its_archive_never_gets_another_realms_bytes`, `realm_archives_survive_replacement_without_aliasing`, `publications_answer_304_only_for_a_tile_they_serve` |
| Writes only under `realms/<name>/` | `an_upstream_miss_is_published_not_kept_locally`, `a_harvest_publishes_only_the_renderers_realm_under_the_bake_realm`, `seeds_publications_only_under_a_realm_of_the_table`, `a_bake_of_the_upstream_realm_lands_where_requests_read`, `a_shared_bake_publishes_and_keeps_nothing_local` |
| An archive is verified on every read and before every publication | `a_corrupt_published_archive_is_never_served`, `invalid_bytes_are_never_published`, `a_corrupt_archive_of_the_upstream_realm_is_repaired_not_served`, `a_rejected_upstream_archive_answers_502_and_queues_a_bake`, `each_upstream_answer_has_one_outcome` |
| Bake queue: only the bake realm, the realm's depth across the fleet, enqueue answers and limits | `only_a_miss_of_the_bake_realm_queues_a_bake`, `a_replica_without_a_baker_queues_its_misses_in_the_rows`, `the_depth_holds_across_replicas_enqueueing_at_once`, `only_a_full_queue_or_a_failed_ask_pauses_a_replica`, `a_busy_enqueue_lock_is_retried_once_and_never_pauses`, `a_replica_runs_two_enqueues_at_once_and_drops_the_rest` |
| Bake queue: the class from published state only; never-baked tiles queued past a queue of rebakes and claimed first; rebakes claimed when none waits; a flood of rebake asks | `the_memory_rows_keep_the_queue_contracts`, `the_postgres_rows_keep_the_queue_contracts_across_two_pools`, `a_flood_of_rebake_asks_leaves_a_tile_never_baked_its_place`, `a_miss_is_queued_as_a_rebake_only_when_its_tile_is_published` |
| Bake queue: one claim per tile, fenced by `claims`; a dead baker is counted | `the_postgres_rows_keep_the_queue_contracts_across_two_pools`, `of_two_bakers_claiming_one_tile_exactly_one_takes_it`, `a_bake_whose_baker_died_is_reclaimed_at_its_expiry_and_counted` |
| Bake outcomes, cooldown, refusal, retried outcome write | `a_failed_bake_is_counted_and_refused_at_the_limit`, `an_unpublishable_bake_is_not_the_tiles_failure`, `an_unpublishable_bake_waits_out_the_cooldown`, `a_bake_that_conflicts_with_its_publications_is_no_success`, `an_unwritten_outcome_is_retried_and_an_unready_realm_gives_the_tile_back`, `an_outcome_is_retried_through_an_outage_without_end`, `an_outcome_whose_error_text_is_refused_is_written_without_it`, `an_outcome_refused_for_good_is_left_to_the_reclaim`, `only_connection_and_server_state_errors_are_transient`, `the_postgres_rows_store_an_error_text_with_control_characters`, `a_cooldown_row_suppresses_the_tile_on_every_replica` |
| A cancel interrupts only the render; a started harvest records its outcome | `a_bake_cancelled_during_its_render_goes_back_to_the_queue`, `a_bake_cancelled_during_its_harvest_ends_and_records_its_outcome` |
| A refusal outlives a change of lease holder | `a_refused_tile_stays_refused_after_a_lease_takeover` |
| Bake row sweep: deletes rows past their use, requeues an abandoned `baking` row | `the_sweep_deletes_only_rows_past_their_use`, `the_memory_sweep_queues_an_abandoned_bake_again` |
| The ledger refuses a digest without a size and a size without a digest | `the_ledger_refuses_a_digest_or_a_size_alone` |
| The bake queue arrives through the object pass | `a_database_without_the_bake_queue_gets_it_from_the_object_pass`, `a_fresh_database_already_has_the_bake_queue` |
| A miss on a replica without a baker is baked by the lease holder | `a_replica_miss_is_baked_by_the_leased_baker`, `a_miss_on_a_replica_without_a_baker_is_baked_by_the_other_and_served_by_both`, `a_tile_one_process_bakes_another_serves` |
| The harvest follows no link and refuses special and oversized files without blocking; the valid siblings are published | `a_harvest_refuses_links_special_files_and_oversized_archives` |
| Strict confinement keeps the renderer's writes in its job | `a_confined_bake_writes_only_inside_its_job` (runs only with `GENERATOR_WORK_TEST_PROTECTED_DIR` set), `strict_bake_refuses_implicit_work_or_display_wrapper` |
| A blob stays stored while a body of it is streamed: a collection on another process keeps it, the client reads every byte, and the pin goes when the body ends or is dropped | `a_collection_on_another_process_leaves_a_blob_being_streamed`, `a_dropped_body_lets_its_pin_expire`, `a_download_on_one_process_outlives_a_collection_on_the_other`, `a_large_file_is_streamed_under_a_pin_of_its_tree`, `a_file_past_the_longest_window_is_streamed_under_a_pin` |
| A dead reader's pin expires; a renewal extends only a row with its margin left; a lapse is counted once and not for a failed pass, and its row is written again by every pass that reaches the database until a write succeeds, after an outage too | `a_dead_readers_pin_expires`, `a_renewal_extends_only_a_row_with_its_margin_left`, `a_lapse_is_counted_once_and_written_until_a_write_counts`, `a_key_lapsed_in_an_outage_is_written_again_by_the_next_good_pass`, `a_failed_rewrite_of_a_lapsed_key_is_tried_again` |
| A handoff pin follows the file's size | `a_handoff_window_grows_with_the_file_up_to_its_cap`, `a_large_handoff_is_pinned_for_its_transfer`, `a_redirected_file_outlives_a_collection_until_its_pin_expires`, `a_handoff_pin_on_one_process_holds_off_collection_on_the_other` |
| No pin, no stream: a small body is read whole, a larger one answers 503, a file gone answers 404 | `without_a_pin_only_a_body_read_whole_is_served` (storage and content), `a_body_whose_file_is_gone_is_a_miss`, `a_blob_gone_by_its_handoff_pin_is_a_miss`, `a_stream_pin_waits_behind_an_unlink_batch` |
| A pass over more than one batch unlinks every orphan hold by hold; an exclusive taker that is only trying holds no pin back, and every hold re-reads the pins and keeps the pinned blob; on a slow disk a hold, the collector's or a writer's reclaim, ends after its time bound | `a_pass_over_more_than_one_batch_unlinks_them_all_hold_by_hold`, `a_stream_pin_is_not_held_up_by_an_exclusive_taker_waiting_on_a_writer`, `a_stream_pin_is_not_queued_behind_a_pass_and_holds_its_blob_against_it`, `a_pin_asked_for_mid_hold_on_a_slow_disk_waits_one_short_hold`, `a_reclaim_on_a_slow_disk_settles_in_short_holds_and_a_pin_gets_in` |
| The server ends a renewal past its cut and a pin given up, so neither keeps a lock; a queued pin past its wait is a lock timeout | `a_renewal_held_past_its_cut_ends_in_the_server`, `a_pin_given_up_holds_no_store_lock`, `a_queued_pin_past_its_lock_wait_is_a_lock_timeout` |
| A store, a re-key and a put-back never replace an intact blob: a failed time refresh fails the store, a copy published meanwhile is kept with links and without, only a corrupt file is replaced; a tree another uid owns opens with a warning | `a_kept_blob_whose_age_cannot_be_restarted_fails_the_store_and_stays`, `a_copy_published_meanwhile_is_kept_unless_corrupt`, `a_publication_replaces_only_when_told_or_without_links`, `a_rekey_keeps_an_intact_file_under_the_new_key`, `a_tree_of_another_uid_is_reported` |
| A store whose kept blob's age cannot be restarted answers 503 with `Retry-After` on every route that stores, and peer sync retries it | `a_store_that_could_not_keep_its_blob_is_retried_later` (content, builder, worlds), `an_upload_whose_stored_image_cannot_be_kept_is_retried_later` (camera reel), `evidence_whose_stored_copy_cannot_be_kept_is_retried_later`, `a_retry_later_answers_its_own_wait` (player reports), `a_stored_blob_that_could_not_be_kept_is_retried` (peer sync) |
| `serve` refuses read-only database sessions | `a_pool_whose_sessions_start_read_only_is_told` |
| The pins keep no index on `expires_at`: the step drops one a database holds, and the sweep takes expired rows without it | `the_expiry_index_step_drops_the_index_and_keeps_the_rows`, `the_sweep_deletes_expired_pins_only`, `sweep_without_expiry_index` (measurement, ignored) |

#### Not yet verified / open

Not yet verified:

- **The asset-bundle and imposter mounts.** Neither is deployed, so nothing is
  measured on them. The protocol relies on a rename within the mount
  replacing a file atomically and on a file and directory sync making a
  placement durable; both hold on the content and item-files claims
  ([Measured mount semantics](#measured-mount-semantics)), and are assumed,
  not measured, for these two mounts until the same probe runs on them.
- **A listing when a lookup is stale.** The protocol relies on a directory
  listing showing another pod's committed rename when a lookup answers from a
  cached miss. The probe saw no cached miss, so this was not exercised on any
  mount.
- **Caches shorter than about 4 s.** The probe's cross-pod checks ran up to
  about 4 s after each change. Whether a lookup or attribute is served from a
  cache for a shorter time is not measured.
- **Modification times against a pod's clock.** The staging ages compare a
  file's modification time with a pod's clock. Their agreement is not
  measured on any mount.
- **Two pods running the protocol.** Every test above runs on a local
  filesystem. The cross-replica cases run as several node states or two
  processes over one directory and one database. The probe measured
  filesystem calls on two pods, not the publication protocol.
- **A descriptor across a replacement.** On the content and item-files claims
  a descriptor fails with `ESTALE` across a rename of a new file over the path,
  as across a delete ([Measured mount semantics](#measured-mount-semantics)),
  and the code treats both alike. On any other mount neither is measured.
- **Read faults of other origins.** The measured fault is a read on a
  descriptor of a file another pod deleted. Whether an open on these mounts
  returns `ESTALE`, how often, and whether reads of a healthy file fail
  transiently are not measured; the tests inject the error.
- **The holding sweep's Worlds leg.** No index serves `worlds.world_scenes` by
  `entity_id` alone, so that leg of the holding rule scans the table. Its cost
  is not measured, and the index is not added until a measurement shows the
  scan.
- **Sub-rules no test asserts.** The 120 s hold age past which nothing is
  renamed or removed; the holding sweep's content guard asked again before
  each batch; an upstream failure returned without asking the conversion
  results; the startup warning of a baker that stands fleet jobs down;
  `bake_queue_rebakes` in `/bvimposters/status`.

Open:

- **A blob transfer cut on another pod: what the pins leave.** The pins of
  [Garbage collection and active use](#garbage-collection-and-active-use)
  keep a blob for its transfer except in these cases: a gateway transfer
  slower than 64 KiB/s on average that is still running when its row expires
  (twice its window); a body whose pod could not renew its pin for more than
  105 s while another pod's unlink ran; a gateway that opens the path after its window. A descriptor on a blob
  another pod replaces by renaming a new file over it fails the same way
  (measured), and no pin addresses it: a store replaces only a file of another
  length (corrupt), and on a filesystem without links two writers of one CID
  can still replace each other's copy in the instant between a probe and a
  rename. In each case
  the client sees a transfer that ends before its `Content-Length`, never a
  short complete body.
- **The pins on the deployed mount.** The pin tests run on a local
  filesystem, where an unlinked file stays readable: they assert that the
  collector keeps the file, not that a read on another pod succeeds. Behind an
  unlink hold a pin waits about the hold's 250 ms bound plus one file
  (measured locally at 270 ms with 20 ms unlinks).
- **The write load of the pins.** Every gateway handoff and every body over
  256 KiB takes a row of `ops.blob_handoff_pins`, and answers 503 without
  one; the load this puts on the production database is not measured
  (DATABASE.md, "Blob handoff pins workload", has the local figures).
- **Mount enforcement.** `TreeBinding::mounted` and
  `StorageLayout::shared_mounts` refuse a tree whose directory is not a
  mount point, but only tests use them: the settings bind every tree with
  `TreeBinding::any`, so a forgotten mount makes a pod-local tree at the path
  instead of refusing to start.
- **A node with no world scene.** The worlds guard never passes there, so the
  holding sweep never retires for "not held": it retires only denied entities,
  and the manifests and files of entities the node stopped holding stay on
  the mount. The same holds while a worlds scenes mirror pass is unfinished,
  which a mirror that stopped mid-pass leaves for good. Each pass says so: a
  warning and the job's progress line carry the reason and how many manifests
  and files were left. The guard is kept as it is.
- **A world's imposters with `IMPOSTERS_DIR`.** The realm table names only
  configured realms and the node's own main realm, so a request whose realm
  is a world (`<origin>/worlds-content-server/world/<name>/about`, or any
  other realm the table lacks) is read through to the upstream by tile and
  crc and kept only in the pod's memory, as a node without `IMPOSTERS_DIR`
  answers any realm, and its spec answers 404; without an upstream both
  answer 404. Such a tile is fetched once per pod while its memory copy
  lasts, and the published archives of the table's realms never stand in for
  it. Only a request whose realm resolves to the name of the upstream's realm
  (`main` by default, which the node's own addresses share) publishes what
  the upstream serves, under `NODE_POSTURE=mirror` as under any other.
- **A published bake counted as a failure.** A harvest that outlasts its
  claim under a baker that lost the lease, or one cut by a shutdown, leaves
  its row to the reclaim, which rests it with one failure more although the
  tile's archives were published. The archives are served; enough such
  endings in a row refuse a healthy tile for the quarantine time. The reclaim
  reads the row alone and cannot tell (DATABASE.md, "A dead baker is a
  counted failure").
- **A file write past its last denylist check.** Files have no tombstone: a
  placement that started before a denial and is past its checks can land
  afterwards. It is never served while the entity is denied and stays until
  the next request for the key or the next sweep that covers it.
- **Unread realm directories.** A `realms/*` directory no table entry reads
  is reported at startup and otherwise left: its archives are not served and
  its tiles are baked again.
- **Setting a published archive aside.** With `IMPOSTERS_DIR` there is no
  operator quarantine: `catalyst bvimposters quarantine` refuses to run, no
  publication row has a quarantine state and nothing writes `.quarantined/`.
  A bad published archive that still verifies has no remover. The bake
  failure count and refusal are rows; a node without `IMPOSTERS_DIR` keeps
  them in `quarantine.json`.
- **Removal of unowned files.** Nothing removes an imposter archive superseded
  by a new CRC, a shared `v<n>/assets/…` bundle no denied manifest lists (an
  entity merely not held keeps its bundles, and so does one denied after its
  manifest was retired as not held), or the files of a version
  directory clients no longer request. Neither mount has a size bound.
- **Required mounts.** The node refuses a publication directory that is
  missing or relative. It does not check that the directory is a mount point
  or carries a marker, so a missing mount under an existing directory is
  written as pod-local storage.
- **Manifest order.** Writers are ordered by generation, not by the producer's
  date. Of two fetches that started at one generation, the first to finish its
  completion is stored, and the other is stored by a later request only while
  a source still serves it.
- **Conversion results with request storing off.** A result the conversion
  job did not publish (cut at its deadline, a file unavailable) is not tried
  again by the job, and with `AB_CDN_STORE_ON_REQUEST=false` no request stores
  it either.
- **Memory.** A read-through holds a whole body in memory (256 MiB bound for a
  bundle), and a pod's memory copy of a file has no age bound, a denied
  entity's retired shared bundle included.
- **Manifest rows with no list.** A live row written outside the node with
  no list and a body that does not parse keeps every shared bundle from a
  denial's retirement until it is rewritten or retired. A tombstone retired before its row had a list has none, so the
  bundles only its manifest listed stay until an operator removes them.
- **Owner of a re-imported blob.** On S3 Files a file's copy expires a day
  after its last access and is imported again from the bucket on the next
  one; whether the imported file keeps the uid it was written with is not
  measured. A blob imported under another uid fails every store that keeps
  it.
- **Unlinks under steady writes.** An exclusive taker of the store lock tries
  for it and never queues, so writers that keep the shared side held without
  a gap defer every unlink; collection then waits for a quiet moment. No
  measurement yet shows how often a deferral happens.
- **Pod-local mode.** Without `ASSET_BUNDLES_DIR`, a bundle or entity-file
  request does not consult the content denylist.
- **Image defaults.** The API image still sets `AB_CDN_CACHE_DIR` and
  `BVIMPOSTERS_STORE_ROOT`. The node does not create either store once the
  shared directories are set.

### Garbage collection and active use

Blob GC may unlink only from registered CID trees. Each tree declares the
rows, embedded references and pins that keep its own copy alive. This applies
to scheduled and operator-triggered collection and to immediate reclaim paths.
The staging sweep covers every CID tree, including item-files, and only CID
trees.

Badge art belongs to the badge writer, cache eviction and scratch cleanup to
their local owners, and replay compaction to Pulse. On the bundle and imposter
mounts only the [removal rule](#removal) removes a key. A version directory
stays valid while clients may still request it, and an imposter archive is
superseded once its tile is baked under a new CRC; nothing removes those or
shared scene bundles. Until a removal job exists, report the size and file
count of each mount and alert before its capacity limit.

Before a writer can publish a new kind of reference, upgrade or disable every
deletion path that can touch its tree. Keep destructive collection disabled
for the affected trees through the migration until a dry run against verified
mounts and the complete reference catalog agrees with known live and orphan
fixtures. Fail closed if a required mount, reference source or pin set cannot
be verified. Recheck reachability under the writer/collector lock on the
actual deletion pass even after a successful dry run.

A download may outlive the last database reference. An opened handle does
not cover the transfer on a shared tree: a read on one pod fails with
`ESTALE` once another pod deletes the file or renames a new file over it
([Measured mount semantics](#measured-mount-semantics)). So a blob is
pinned for the whole transfer, and every unlink under the exclusive store
lock keeps a pinned file
([pins](../../services/catalyst/storage/src/gc/handoff.rs)):

- A body of at most 256 KiB is read whole before the response starts. No
  descriptor outlives the read, so it needs no pin.
- A larger body the node streams holds a stream pin: taken under the shared
  store lock before the first byte, with the file opened again under it,
  renewed every 60 s while the body lives and left to expire, within 5
  minutes, once the body ends, the client drops it or the pod dies. A renewal
  extends only a row with 30 s of life left and is cut after 10 s, so an
  unlink check reads the renewed row or the old one while it is still live.
  A failed renewal is tried again every 15 s; a pod that cannot renew for
  105 s or less lapses no pin. A lapsed key is counted and logged once, and
  every renewal that reaches the database writes its row again until that
  write succeeds.
- An unlink never makes a pin wait while it is itself waiting: its exclusive
  lock is tried every 10 to 50 ms up to its wait and never queued, since a
  queued exclusive request holds every later shared request behind it while
  a writer holds the shared side. A taker that runs out defers.
- A path handed to the gateway is pinned for 60 s plus the file's size at
  64 KiB/s, since the node cannot see the gateway finish. A file that would
  need more than 1 hour is streamed by the node under a stream pin instead.
- Without a pin a body over 256 KiB is not served: the route answers 503.
  The database a pod cannot reach may be reachable from the collector's pod,
  and a collector past its reference read unlinks without the database. A
  pin whose check finds the file already gone answers 404. `serve` refuses to
  start when its database sessions are read-only, where no pin can be taken.
- A store keeps a blob already there and restarts its age, which needs the
  blob's ownership, so every process writing a tree runs as the uid that owns
  its blobs. A store whose restart fails is refused as retryable: the route
  answers 503 with `Retry-After: 5`, and peer sync retries the deployment. A tree whose root another uid owns (a volume root owned by root
  with an `fsGroup`) opens with a startup warning. A deployment runs every
  process that mounts a tree as one uid, and an S3 Files access point that
  sets `posixUser` gives every file written through it that uid; whose a
  file the file system imports again from the bucket after its copy expired
  is not measured.

Every expiry is set and compared on the database clock. What the pins leave
is listed under [Not yet verified / open](#not-yet-verified--open). A promised
resume window needs a reference or a bounded pin through that window. An
ordinary CID lookup after the last reference is collected may return 404. For
in-flight uploads and renders, the sweeper must check ownership or use an
enforced maximum lifetime shorter than its stale threshold, including
processing after receipt.

The current collector enumerates the content and item-files trees and tests
both against the same set of CIDs. A private reference can therefore keep a
public copy alive. A new evidence tree would be skipped. The periodic staging
sweep currently visits only the primary content root and removes any `*.tmp`
file older than an hour. The CLI and admin GC, immediate reclaim and staging
sweep must all use the namespace bindings before enabling the corresponding
cleanup in the new layout.
[Collector](../../services/catalyst/storage/src/gc.rs) ·
[Staging sweep](../../services/catalyst/src/serve.rs) ·
[Upload spool cleanup](../../services/catalyst/storage/src/upload_spool.rs)

## Rollout and recovery

1. Inventory actual mounts, the image's `/data` defaults and directory
   overrides on each writer. Preserve existing settings and standalone
   filesystem layouts during rollout. Keep `STORAGE_ROOT_FOLDER` as a
   compatibility input. Bind scratch independently of a blob tree's parent.
   Keep directory overrides ending in `_DIR`, file overrides in `_PATH`, and
   `_FILE` for file-backed secrets. In the mounted deployment, each access
   point holds a marker file written once by an admin job; a writer checks its
   marker at startup and refuses writes when the mount or the marker is
   missing or names another namespace.
2. Mount the **existing** content and item-files claims at the new paths.
   Access point roots do not depend on the container path, so this moves no
   data. Preserve their access points, bucket prefixes, shard function and CSI
   options. Coordinate the image settings, init container and importer.
   Change direct path consumers to the storage handles and test the namespace
   registry against those consumers. A physical rename of a directory in S3
   Files rewrites backing objects.
   [S3 Files synchronization](https://docs.aws.amazon.com/AmazonS3/latest/userguide/s3-files-synchronization.html)
3. Create the new access points before the application change that mounts
   them; otherwise the single API pod stays pending and the node is down. Each
   needs the access point, its ARN in the file-system policy, a static
   persistent volume and claim, and `rsize=65536` where a directory grows
   wide. Keep them on the same file system and bucket, so they inherit
   versioning, Object Lock and the existing export alarms.
4. Provision badge art before its first publication. Point the API and any
   importer at the new mount. Nodes serving upstream badge URLs can keep that
   setting. For an installation with locally authored art, copy and verify it
   before switching the route. Migrate existing report attachments only after
   collection is scoped by namespace: copy and verify, switch authorized
   readers and writers, then retire old copies with the collector after
   checking for independent public references.
5. The pod-local caches are not migrated. The change that mounts the new
   paths replaces the API pod, which deletes its `/data` volume, including
   the asset-bundle cache and the imposter store. The shared bundle and
   imposter mounts start empty and fill from the upstream CDNs, conversions
   and bakes. The cutover sets `ASSET_BUNDLES_DIR`, `IMPOSTERS_DIR` and
   `IMPOSTER_BAKES_DIR`, with `BVIMPOSTERS_REALMS` and, on a fleet that
   bakes, `BVIMPOSTERS_BAKE_REALM` the same on every replica, and removes
   `AB_CDN_CACHE_DIR` and `BVIMPOSTERS_STORE_ROOT`, which the catalyst image sets
   (`infra/containers/images.nix`), so the deployment overrides them. With
   `IMPOSTERS_DIR` the
   bake queue and bake failures are rows of `ops.imposter_bakes`; the old
   markers are lost with the volume. With `BVIMPOSTERS_BAKE_ENABLED` and
   `IMPOSTERS_DIR` the node refuses to start without `IMPOSTER_BAKES_DIR`, a
   setting a node without the shared mount accepted. Every request is a miss
   at cutover: the first reads go to the upstreams and bakes. Where a node
   keeps its old volume, the node no longer opens, sweeps or evicts the
   replaced store (`AB_CDN_CACHE_DIR`, `BVIMPOSTERS_STORE_ROOT`) and logs a
   warning at startup while it still holds files; the operator deletes it
   once the shared root serves. Nothing removes it automatically.
6. Pulse moves to `comms-pulse-state` in a change of its own. Its current
   journal is on an `emptyDir` and is lost when the comms pod is replaced.
   The first start on the new claim runs with `PULSE_REPLAY_STATE_INITIALIZE=true`,
   which creates the journal and its floor and keeps admission closed for one
   skew window; without it a missing journal fails startup. Every later start,
   with the setting unset again, requires them.
7. Align database recovery with restorable file versions. A successful
   filesystem write can precede its export to S3. A file restore point must
   be at least the database restore point plus the maximum export lag, and
   old object versions must be kept for at least the database's
   point-in-time window. For mutable badge paths, restore the object version
   paired with the database restore point. The existing export-age,
   export-failure, pending-export and lost-and-found alarms watch the file
   system, including new access points on it. Record how to restore the
   required credentials and keys.
8. Record these consequences of the bucket's settings. Every object version is
   locked for 14 days, so rewritten badges, leftover staging
   files and replaced bundles keep 14 days of versions, and report evidence
   cannot be deleted sooner. Only files under 128 KiB are imported into the
   file system on access, so most bundles and imposter archives are read from
   S3 directly.

## Acceptance

- Upload the first batch of a deployment on pod A. Replace it and complete the
  deployment on pod B. Verify an existing CID and a new CID through both the
  API and any configured gateway.
- Exercise interrupted publication, concurrent same-CID writes and GC on each
  tree. Verify authorized private reads, independent lifetimes for identical
  public and private bytes, and cleanup on both local and shared volumes.
- Run the dry run and destructive pass in a disposable two-pod environment.
  Start with an aged orphan, a referenced blob and a CID present in two trees
  with a reference in only one. Race publication against deletion, remove the
  last reference during a download on another pod, and delay the gateway
  open. Verify the transfer and any promised reopen succeed, the orphan is
  collected, and each copy follows its own references. The download is one
  the pins cover: a body the node streams, or a gateway transfer that keeps
  at least 64 KiB/s. Run cleanup during a
  slow upload and render and verify both finish. Include a missing mount and
  an unavailable reference source and verify deletion is refused for the
  affected tree.
- Delete a blob on pod A and check for it on pod B within one second. Verify
  that pod B does not commit a reference to it.
- The shared asset-bundle and imposter mounts: run the cases of
  [Acceptance tests](#acceptance-tests) on two pods over the deployed mounts.
  Include a pod replaced after it published, with the sources and generation
  disabled, the same tile coordinates in two realms, and a publisher killed
  between its rename and its commit. Those tests run on a local filesystem;
  on the deployed mounts the cases are listed under
  [Not yet verified / open](#not-yet-verified--open).
- Upload and replace a badge at one URL, read it on another pod, and restore
  the earlier file version alongside the database. Account for the URL's HTTP
  cache lifetime when checking a replacement.
- Replace Pulse and replay a handshake that the old process accepted after the
  new process's start time, within the skew window. Verify it is refused.
  Remove the journal while its marker exists and verify Pulse does not start.
  Start Pulse on an empty volume and verify admission stays closed for one
  skew window.
- Verify an absent required mount disables its writer and that bounded scratch
  growth preserves active work. Measure recovery time and missing references
  in an isolated database-and-files restore before enabling migrated writers.

## Alternatives considered

- **One volume for the whole node.** A single mount simplifies standalone
  setup. Across replicas, pod-local storage loses acknowledged files on
  replacement, while a shared volume exposes local work queues and eviction
  to competing processes.
- **Flat namespaces with placement recorded only in code.** Shorter paths
  hide which directories operators must restore and which they can rebuild.
- **One directory per service.** Separating Worlds and Catalyst duplicates
  identical assets and requires readers to know which service wrote a CID.
- **Independent directory settings for every writer.** Overrides support
  self-hosted layouts. Without a declared backing store, a missing mount can
  still leave a writable local directory that disappears with the pod.
- **File handling in each domain.** Separate implementations repeat staging,
  cleanup and collector coordination. Namespace handles let domains keep
  their authorization rules and use the same publication guarantees.
- **A per-pod cache for asset bundles and imposters, or one in front of the
  shared mounts.** Each replica would hold and refetch its own copy of the
  same files, promotion to the shared mount would add a second store with its
  own eviction races, and converted assets would have to be migrated when
  conversion moves into the node.
- **File locks or hard links for publication.** A hard link refuses a second
  writer, but S3 Files answers every link with EMLINK. A file lock with a
  check and a rename works across pods, but records nothing to verify bytes
  against or to retire by, and a client cut off from the server can lose its
  lock and still finish the rename.
- **Imposter bake markers on the shared mount.** File locks work across pods
  on S3 Files, but a table keeps the queue and the failures visible and
  durable without depending on directory listings.
- **Opening the Pulse journal fresh at every start.** With the admission floor
  moved one skew window past the start, no volume would be needed, at the cost
  of refusing every handshake for that window on each restart.
