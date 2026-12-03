# Database design contract

Applies to content, Explorer, social and every domain added to `catalyst`: our
application of Richard Fabian's [*Data-Oriented Design*](https://www.dataorienteddesign.com/dodbook/)
to PostgreSQL. Fewer crates is an architecture target; table count follows
the data and its operations.

## Principles and decisions

- **Describe the workload first**: inputs, outputs, row counts, skew, fan-out,
  read/write rates, payload sizes, freshness. Keep expected and measured scale
  apart.
- **Store facts with explicit keys and dependencies.** Separate independently
  changing relationships; declare uniqueness, required values and ranges.
  Give every derived value a named source and update rule.
- **Process useful sets.** Select due work and needed rows in SQL, transform
  bounded batches, keep external validation out of the commit transaction.
- **Move fewer bytes.** Filter and deduplicate keys before fetching large
  payloads; choose indexes from predicates and ordering.
- **Confirm improvements** against an explicit latency, throughput or resource
  budget, write costs included.

## Schema and ownership

1. A schema names an authority and lifecycle. Shared facts have one
   authoritative relation; join across schemas in SQL. Match meanings and keys
   before merging duplicate schemas or same-named tables. Preserve source IDs;
   chain-derived identity includes network, contract and token.
2. Model memberships, friendships, favorites and permissions as keyed
   relations, with explicit acceptance/blocking and local-versus-mirrored
   semantics. No universal entity/attribute table; no JSON document holding
   unrelated, independently updated facts.
3. Keep opaque protocol metadata and ordered auth chains as documents when read
   as a unit; use typed columns or relations for fields used to join, filter or
   update independently. Do not split columns mechanically. Original
   hash-addressed bytes stay immutable in the blob store; never reserialize
   JSON to reconstruct signed or content-addressed input.
4. Start with `PRIMARY KEY`, `UNIQUE`, `NOT NULL`, row-local `CHECK` and
   suitable foreign keys. For every omitted relationship constraint, record its
   invariant, enforcing write path and deletion behavior. Use a cross-schema FK
   only with a shared restore/deletion lifecycle; otherwise keep FKs inside the
   owning schema and define reconciliation. `CHECK` is not a cross-table
   invariant mechanism.
5. Label projections. `active_pointers` and `deleter_deployment` derive from
   deployment ordering and must change atomically with accepted deployments; a
   rebuild must reproduce tie-breaking and deletion semantics. Peer cursors,
   failed retries and `local_entities` provenance are durable: a cache rebuild
   must not discard them or infer local authority from peer data.
6. Keep frequently scanned keys and state small; fetch auth chains, metadata
   and blobs only where needed. Split out a payload relation only after
   measuring row width, updates and joins (TOAST already stores large values
   out of line).
7. Land a DDL change twice once a database is stamped: in `schemas/*.sql` for
   new databases and, when it touches an existing table, as an additive step in
   `schemas/migrations/` (`catalyst schema migrate` applies each once and
   records it in `meta.schema_steps`; `services/catalyst/tests/`). A step
   that drops, renames, retypes or deletes is refused: that change is its own
   reviewed release (record the data-safe release procedure and evidence in the task report).
   A changed body of a hash-named function (`content.deploy_entity_<hash>`,
   `content.unpublish_scene_<hash>`, `social.world_authorization_started_<hash>`,
   `social.world_secret_refund_<hash>`, the `explore.*_<hash>` functions the
   generated columns call) is a new function; `migrate` creates it and
   leaves the old one for binaries still calling it. `catalyst schema status`
   lists the old ones as superseded after migrate (run before `migrate`, that
   includes the one the running binary still calls), never one a column
   default, a generated column or an index still calls (`pg_depend`; dropping
   it would take the column or the index with it); drop the listed ones by
   hand once no process runs an older binary.
   A step that adds a column calling such a function creates it first with
   `CREATE FUNCTION`, skipped when the database has it. A body that computes
   the same values at a lower cost is the one in-place change: the binary
   hashes it under a new name for fresh databases, and a step replaces the
   shipped name's body with it (`CREATE OR REPLACE FUNCTION`), so the
   generated columns of a migrated database take the new cost without a
   rewrite; a test pins the replacement to the binary's definition and a
   test shows both bodies agree on every input a generated column can pass
   them (`0033_explore_recurrence_one_pass`; `raw` is NOT NULL, and a SQL
   NULL `raw` is the one input where the `live_until` bodies differ).
   The `deleter_deployment` repair runs once per database and repair version
   (`content.system_properties` key `deleter_repair_version`, only ever
   raised), at a sync leader's bootstrap or a non-syncing process's startup.
   During a rolling deploy an older binary still writing can leave rows the
   repair's rules would change after the marker is set; the next sync leader
   bootstrap repairs them, or restart a sync leader once the rollout is done.
   The repair marks each snapshot window whose rows it superseded with
   `content.snapshots.outdated` (step `0026_content_snapshots_outdated`, a
   constant default without a rewrite; the table holds a few dozen rows, one
   per generation window). The generator's tick scans for the flag and
   regenerates those windows; the row keeps its real `generation_time`, which
   `/snapshots` publishes as upstream does.

Content sync looks up peer snapshot receipts by primary key in batches during
bootstrap and periodic refresh. A receipt records the entity types already
processed. Unfiltered coverage uses a null array. Migration 0061 initializes
older receipts to an empty set. On the first sync pass after upgrade, the
leader can redownload and parse every advertised peer snapshot with a legacy
receipt, including on unfiltered nodes. The existing snapshot concurrency
bounds parallel work, and the deployer still skips entities already present.
Writes extend coverage and a peer's cursor advances after its receipts are durable.
Peer downloads use temporary staging. The blob collector can reclaim old
peer snapshot files once their final owning reference is gone. A local
published snapshot continues to retain its blob.

Several processes can share one blob store. Each store writes staging files
under a name with a random token of its own (`<cid>.<token>.<seq>.tmp`), so
two processes never pick the same staging file, and a hash that is already
stored with the expected length is kept in place, with its modified time set
to now, rather than replaced. Opening the store sweeps nothing: the leased
`storage-staging-sweep` job, run by `serve` every six hours (by one process
per lease namespace; with leases off, by every `serve` that runs fleet
jobs), removes staging
files older than an hour. A process that keeps a staging file open longer,
as the sync leader does with a peer snapshot while it reads it, refreshes
its modified time every ten minutes so the sweep leaves it.

New local deployments require an array when `content` is present. Peer replay
reads an explicit null as an empty list for compatibility with legacy manifests.
Both paths accept at most 25,000 declarations per entity, counted before hashes
are deduplicated. An older manifest above that limit can remain stored on the
node that accepted it. A new deployment or a replay of that manifest fails
validation. The `content_sync_manifest_rejections_total` counter reports peer
rejections with the reason `declaration_limit` or `invalid_cid`.

## Fleet job leases

Workload: one dedicated session per process that runs fleet jobs (`serve`,
`index`, and `catalyst pulse` for its generation lease), beside its pool. It
holds one session advisory lock per job the process runs, keyed
`(hashtext(namespace), hashtext(name))`. Taking a lease writes one row of
`ops.job_lease_fence` (below); the Pulse lease writes none. Each standby job
asks for its lock every `JOB_LEASE_POLL_MS` (15 s, plus up to a quarter of
jitter); the keeper runs one statement every `JOB_LEASE_KEEPALIVE_MS` (5 s).
Production rates are unmeasured.

Invariants:

- The locks belong to one backend. `DATABASE_URL` must reach PostgreSQL
  directly or through a pooler in session mode; a pooler in transaction mode
  hands one backend to several clients, and a lock taken there is held by none
  of them. The session compares `pg_backend_pid()` across two statements when
  it connects, and each keeper pass reads the pid again with the session's
  granted locks in `pg_locks`. A changed pid or a missing lock loses every
  lease of the process and counts in
  `dcl_job_lease_session_faults_total{reason}` (`backend_changed`,
  `lock_missing`). A pooler that happens to keep the client on one backend
  passes until it moves it.
- The session sets `statement_timeout` and `lock_timeout` to four fifths of the
  keepalive and `idle_in_transaction_session_timeout` to three keepalives. A
  control operation (a job's bounded statements on the session) whose statement
  the database refuses, a slow one included, fails alone: the session rolls its
  transaction back at once and keeps the leases. An operation that outlasts the
  keepalive on the client, or an error that ends the backend, loses every
  lease. The session's own statements (acquire, release, the keeper's check)
  drop it on any error.
- Control operations bound their transactions at 2 s with `SET LOCAL`, which
  replaces the session's bound inside them, so `JOB_LEASE_KEEPALIVE_MS` is at
  least 3000.
- A lock key is 32 bits of `hashtext(name)`. `serve` and `index` refuse to
  start when two of the leased jobs they spawn share a key. A name a job takes
  itself (the chain index supervisors' per-index leases, `sync` taken by the
  deleter repair) is not in that check: it is refused when it is acquired, if
  its key belongs to another name the process already asked for, and the job
  reports the collision and stands by.
  Across processes, `ops.job_lease_fence` holds one name per key in a
  namespace, and the second name to claim is refused.
- Every process on one database uses the same `JOB_LEASE_NAMESPACE`, the Pulse
  process included; changing it is a coordinated restart, because the old and
  the new name do not exclude each other.
- A lease stops a job only at its next cancellation point. A process notices a
  lost session within about two keepalives, and the pass it is running may
  still finish. The fence below keeps that pass's transactions from committing.

`ops.job_lease_fence` is the fencing generation of each lease: one row per
lease name ever taken in a namespace (`namespace`, `name`, the name's lock key
`name_hash`, `generation`, and the claiming session's `backend_pid` and
`claimed_at` as diagnostics). Workload: one upsert by primary key per lease
acquisition (process start, takeover, a retry after a failed pass) and one
`SELECT ... FOR SHARE` by primary key per fenced transaction; about a hundred
rows per fleet. Rates are unmeasured. The primary key serves both; the unique
constraint on (`namespace`, `name_hash`) exists for the key invariant, not for
a read. The `catalyst-jobs` crate is its only writer.

- An acquisition raises `generation` on the session that holds the lease's
  lock, in the acquisition itself. A lease whose claim fails (a timeout, a key
  another name holds) is not taken, and its lock is given back.
- A transaction that writes under a lease reads its row `FOR SHARE` as its
  last statement before `COMMIT` and rolls back unless the generation is its
  acquisition's (`Fence::check`, `JobContext::check_fence`). The next claim
  waits for that row lock, up to the lease session's lock timeout. So a
  transaction that passed the check commits before the claim, and one that
  checks after it is refused: once a claim committed, no transaction of an
  older pass that makes the check commits.
- A check made early in a long transaction holds the next acquisition back
  until the transaction ends or the claim times out and is retried.
- The fence covers database transactions that make the check. A write outside
  one (an upstream call, a blob) keeps its own guard, and so does a pass that
  does not need a second process to go wrong.
- `shop.chain_cursor.owner_generation` stays the fence of the chain index
  projections, and `social.pulse_authority_generation` that of Pulse.
- Rows are never deleted: a generation that restarted at 1 would match a
  stale pass's. A point-in-time restore takes the table back with the data it
  fences, and every process claims again when it starts.
- A binary from before the table takes leases without claiming, and its
  passes make no check. The process that runs fleet jobs is stopped before a
  newer one starts, also for a rollback.
- Not imported: the TS import does not read or write this table.

## Fleet operator controls and job observations

Workload: low-rate operator edits; one keyed sync-control read before a new peer
fetch or snapshot pass and while waiting (one-second poll); one keyed cache-epoch
read per process on a non-leased one-second tick, including API-only replicas; the existing 15-second snapshot tick reads its
pending generation. Production rates and latency are unmeasured. Content owns
`content.sync_control`, `content.snapshot_control` and
`content.deployment_cache_control`, each a typed singleton with a primary key.
The operator console updates them through passed transactions, committing the
`ops.admin_audit` record atomically. Bootstrap seeds only newly created tables;
neither restart nor repeated migration resets intent. Missing authority fails
closed for controlled work; cache refresh errors preserve the last observation.
Authority reads and operator edits use local two-second statement, one-second lock
and three-second idle-transaction timeouts under a three-second client deadline.
A lost COMMIT result is reported as unknown, with a status endpoint for reconciliation.
The TS importer does not read or write these control tables.

Sync revision changes serialize on the singleton; force increments its generation
and resumes. Fresh reads admit new work; already-admitted external work may
finish, including the remaining queued downloads of an admitted snapshot pass.
A snapshot pass acknowledges only its captured generation after success,
using the active lease session when leased. Failed/cancelled work does not consume
requests. Pending requests, including later requests, respect a failed pass or acknowledgment's
15-minute cooldown (or its shorter configured interval); that local cooldown
resets on generator restart. A pause stops a sync stream cleanly and retains an
incomplete bootstrap phase without failure reporting or retry-delay growth.
Cache keys carry the monotonically observed process epoch, so a late fill under
an old epoch cannot populate a new epoch. A local flush observes its commit at
once; remote observation has a healthy target of at most five seconds. Cache
hits require no SQL. Data caches keep their existing five-second TTL and bounds.
Authenticated sync and snapshot controls remain emergency exceptions to
OPS_WRITES_ENABLED, including durable fleet edits from a writes-off API replica;
cache flush and operator data edits remain gated.

The root operator plane owns `ops.process_jobs`: one UUID incarnation key, process
label, database sample time, truncation marker and one JSONB job snapshot replaced
as a unit. This document contains diagnostics only, never independently mutable
control authority. Each serve publishes every five seconds even with fleet jobs
disabled. The snapshot holds at most 512 jobs, bounded text fields and 4 MiB;
the sample-time index supports deletion of at most 128 rows older than 24 hours
per publication. Reads consider at most 128 recent processes and return at most
4,096 jobs, reporting truncation. Freshness expires after 30 seconds. Cost is
O(processes × jobs) retained data and one small transaction per process per tick.

Lease acquisition captures the PostgreSQL backend PID/start timestamp and exact
two-integer advisory key hashes under the existing bounded lease operation.
Admin reads compare these identities to `pg_locks` and `pg_stat_activity` in the
current database. A missing/hidden identity is unknown, not permission; a stale
job snapshot never becomes authoritative because its reported state says running.
Both HTML and API use this reader and include durable sync intent, requested and
completed snapshot generations, cache epoch and the Worlds cleanup singleton's
attempt, start/finish, interval, outcome and last success. A pending generation
requires an enabled, ready worker; accepting it does not prove one exists.
The jobs API's rows are per process and job; database failure returns 503 and
HTML reports unavailable, never zero or an empty fleet. No new
connection pool or scheduler is introduced.

Worlds owns `worlds.partial_upload_cleanup`, a typed singleton recording attempt
generation, start/finish, runner interval, outcome and independent last success.
There are O(1) writes per cleanup attempt, and a keyed read only on throttled
upload paths through the transaction's existing connection. Database time drives
the retry estimate; a finished attempt plus its interval informs the next retry
even after failure, while success advances only on actual success. An older
completion cannot overwrite a newer attempt's status. Missing/running observation
uses a conservative full interval. A failed diagnostic SQL read preserves the
429 with a conservative full configured expiry plus cleanup interval, without
borrowing another connection. The optional read uses local SQL statement, lock
and idle-transaction bounds so queued rollback and entity-session unlock can
finish while a diagnostic table remains locked. The attempt generation is the stale-completion
guard; the other timestamps and outcome are also shown by operator diagnostics.
The estimate is not a guarantee of reclaim
or an exact scheduler wake after manual runs/failover. Existing staging error and
429 response contracts remain in place. The importer does not target this table.

All new tables use the additive object pass; no reset or data rewrite is needed.
Drain older serving binaries before relying on durable fleet controls. The
[fleet operator decision](docs/adr/2026-12-01-fleet-operator-controls.md) states the
authorization/completion boundary and rollout constraints.

## Shared rate limit buckets

`shared::fleet_limit` keeps the token buckets every process of the node shares in
`ops.rate_limit_buckets`, primary key (`scope`, `key`). `scope` is the limit's fixed
name (at most 64 characters); `key` is the identity the limit's owner names (a
wallet, a client address bucket, a pair), lowercased, at most 512 bytes. `full_at`
is when the bucket is back to full. A row whose `full_at` has passed and no row
are the same bucket. The
[fleet-wide limits decision](docs/adr/2026-12-02-fleet-wide-rate-limits.md) states
the two tiers and the failure rule.

Workload. One statement per spend the process's own bucket admitted: a
conditional upsert by primary key that moves `full_at` only when the spend fits,
decided on the row version it locked, plus one keyed read of the same row for the
wait a refusal names. A refused spend writes nothing, and a request the process's
own bucket refuses reaches no statement, so one identity can cause at most its
budget of writes per refill window per process. A refund is one keyed update.
Rows live from a key's first spend until its bucket refills: one window at most,
between a minute and a day by limit. The row count is the number of identities
that spent within their limit's window. Production rates and latency are
unmeasured; no caller uses the table yet.

Each spend runs under a 250 ms client deadline that includes the pool wait. On
an error or a missed deadline the process's own bucket decides and
`fleet_rate_limit_store_unavailable_total{scope}` counts the spend.
`fleet_rate_limit_shared_denials_total{scope}` counts spends only the shared
bucket refused.

The leased `fleet-rate-limit-sweep` job, run by `serve` every 5 seconds, deletes
at most 1,000 full buckets a pass in `full_at` order through
`rate_limit_buckets_full_at_idx`, skipping rows a spend holds locked. The database
clock supplies every time the statements compare, so processes need no
synchronized clocks. There is no foreign key: a key need not name a stored
account. The rows are disposable; a restore or failover that loses them re-opens
each budget once. The table arrives through the additive object pass, and the TS
importer does not read or write it.

## Worlds, persistent storage and scene hosting

One worlds subsystem owns deployment/permission lookup, world/player storage
and authoritative scene hosting, on the shared pool with explicit
realm/scene/namespace and player scope. Keep the storage namespace distinct
from a deployment's content hash. Each world scene has a stable identity
(`explore.world_scene_place`) following Places' overlap rule: overlapping
exactly one active scene retains it, including a moved base; overlapping none
or several creates a new identity. A new identity is the UUIDv5 (URL namespace)
of `<lowercase world name>:<entity id>` for the deployment that creates it, the
value Places derives for the same deployment
([decision](docs/adr/2026-12-02-place-ids-from-the-creating-deployment.md));
when that id already names an identity of the world, active on other parcels
or retired, the scene gets a random one. Identities created before this rule
are random and unchanged. Retired identities keep their storage rows and are
never bound to a deployment again.

A DCL NAME world's publish is authorized during validation, before its write
transaction, and re-checked inside that transaction. After the transaction
takes the world's publish lock and row lock, it holds the names index's
publication row (the Ethereum `nft` cursor) `FOR SHARE` and reads the NAME's
holder under it. A fold withdrawn since validation answers 503 `nft-index`; a
holder replaced since then answers the owner's 400 refusal, or 409 to a scoped
grantee, who retries against the new owner. Either way the world keeps its scene
and owner. No withdrawal, refold or publication of the NFT index commits while
the share is held. The NFT fold locks that row `FOR UPDATE` from its first
projection write to its commit, and the sales fold locks it `FOR UPDATE` at its
publication step. Every publication or withdrawal updates it. None of those
transactions takes a world lock, so the order (world locks, then the cursor)
cannot deadlock. The share is taken only in that short write transaction, after
upload, hashing and validation. A fold's publication waits only for the scene
writes already in progress when it asks for the row. A publish that arrives
during a fold waits for that fold's commit, and then reads its publication. The
whole wait is bounded by `HOLD_WAIT` (5 s, as the share statement's
`statement_timeout`, restored after it; a caller already under a shorter bound
keeps it), including a wait queued behind another fold. Past it the publish
answers the names index's retryable 503, so it never holds the world and store
locks behind a long refold. A transient database fault reading the names index
(a lost connection, a deadlock or serialization failure, a cancelled statement)
is the same retryable 503, with a fixed message; any other failed read is the
fail-closed 403. Personal and ENS worlds, and a node reading NAMEs from the
subgraph, hold nothing.

Partial batches for one entity hold a session advisory lock from their first
pending-upload/replay read through the staging or committed-publication decision.
The guard owns one connection from the shared pool, and every guarded query and
short transaction uses it; this supports a pool with one connection. A permit
budget shared by CoreState bounds partial-session owners to
`min(upload_limit, max(1, pool_max / 4))`. Permit waits use the existing request
timeout; failed lock attempts return both checkout and permit before retrying.
Staging commits remain independent of blob persistence. Cancellation or
uncertain unlock closes the session. Connection ownership precedes the name
deny-list refresh mutex, and ordinary readers return their checkout before
waiting for an active refresh. Publication releases the session before its
existing synchronous postcommit access revocation and other effects, which still
finish before the response. Cleanup retains its independent store lock and
expiry rules. See the
[session ownership decision](docs/adr/2026-11-16-worlds-partial-upload-session.md).

Partial (multi-request) world publishes stage in `worlds.pending_scenes` and
`worlds.pending_scene_files`, with no world row until the completing batch's
publish transaction consumes the upload and writes its
`worlds.completed_scene_uploads` receipt. Upload counts and staged bytes are
admitted under advisory locks (deployer, world, node budget); the per-world
count and byte sums read `pending_scenes (world_name, created_at)`. The blob
collector keeps every file a pending row names, and a leased job reclaims
expired uploads under the exclusive store lock, unlinking only files a
batch of that upload wrote (`pending_scene_files.written`). Local content
deploys (`POST /entities` and partial publication) and world scene deploys
take that lock's shared side in their write transaction and re-check every
file they name, so an unlink batch never removes a file such a deployment
references; a content deploy waits at most 5 s for it and answers 503 past
that. The peer-sync flush (read-through's too) takes the shared side in its
batch transaction and probes the batch's distinct files there. A missing
entity file is stored again from the bytes the buffered entity was validated
from, unless the denylist withholds the entity; an entity whose file stays
gone is left out and recorded in `content.failed_deployments` for the retry
worker, and the rest commits.
Content's two entity-file evictions run in any `serve` process under the
exclusive lock, waiting at most 1 s and keeping the file past that: a
refused or undecided read-through copy is unlinked only if no reference
names it (its own `content.failed_deployments` rows aside, since a retry
fetches the entity again), and a corrupt entity file is moved aside and its
moved bytes re-verified there before they are unlinked (a valid moved copy
goes back unless a newer one took the path), so a valid copy another
process stores without the lock meanwhile stays. After a corrupt-file
eviction finds the lock busy, its process leaves that entity's file for 5
minutes. So neither removes a valid entity
file of a deployment another process committed, and a sync leader that buffered
the entity stores it again in its flush. So the unlinks that skip the age
floor never remove a file a content deployment commits: the history prune
and content's partial-upload cleanup, which deletes up to 20 expired
uploads' `content.pending_deployments` rows and unlinks the files they wrote
(`pending_deployment_files.written`) that no reference names in one
transaction under the exclusive lock. It reads the world scenes' content
lists before taking the lock and, under it, only the rows written since; a
lock still busy after 30 s ends the run, and uploads that wrote no file go
without it. An upload a newer deployment overtook is released the same way
within its request, which takes the lock only if it is free and otherwise
marks the upload expired for the cleanup's next run. Builder's item file
uploads store their blobs in the item-files tree first, as a content deploy
does, then take the shared side, at most 5 s and then 503, re-check every
blob (503 when the collector removed one) and hold it until the
`builder.uploaded_contents` rows naming them commit. Video uploads take the
shared side the same way before checking whether the blob is stored and hold
it until its row commits. The other writers that commit a row naming a blob do
the same through `gc::store_for_row` (the shared side, at most 5 s, then the
blob stored unless present, in the row's transaction): the camera-reel
import, community thumbnails and contents, MLS blobs, cached profile images,
worlds settings thumbnails, event posters, outfit thumbnails and the snapshot
generator's window files (stored first, then checked again with the
`content.snapshots` row, the shared side taken after the snapshot rows lock so
a wait behind the deleter repair holds no store lock). One collector run at a
time holds the run lock across the fleet; `POST /gc` answers busy and
`catalyst storage gc` exits with an error while another run holds it. A worlds mirror pass re-checks the blobs its rows name under
the shared side and fails when one is gone, for the next pass to fetch
again. Camera-reel uploads and player report evidence commit their row
before storing the blob, so an unlink batch's reference read keeps it.

`worlds.thumbnail_aliases` records one immutable SHA-256-to-CID mapping for
each distinct mirrored thumbnail that the raw-leaf CID cannot name, including
images larger than one 256 KiB chunk. The mirror checks the SHA-256 digest
before inserting the mapping under the same store lock as the settings write.
The mirror and the cutover importer record aliases even when the world keeps
its local settings. The importer uses the verified blob inventory. Legacy
hex reads probe the primary key after a raw-leaf miss. The collector uses
the alias CID index to protect imported aliases and aliases that predate
expiry tracking. Other aliases protect their blobs for 30 days after
renewal. The mirror renews an alias at most once a day while the source
still publishes it, including when local settings take precedence. A
world's current thumbnail also has its own reference. Once an alias
expires, the blob is collectable if no other reference keeps it. The
hash-to-CID mapping remains, and the content denylist can withhold the bytes.

Read-through copies (explore's satellite, manifest and poster mirrors) take
no lock: a removed blob is fetched again on its next read.

Genesis storage management requires LAND rights at the requested parcel, using
the published LAND manager index or its configured document source. Without a
document source, only ownership at that parcel grants authority; scene-admin
roles do not grant storage authority.

Adding a Genesis place to a community reads the same LAND state: the place
belongs to the owner of its base parcel (or of the estate that holds it), never
to the owner its scene metadata names
([decision](docs/adr/2026-11-21-community-genesis-place-owner.md)).

Storage collaborators are wallets in an active local world deployment's or
active Genesis deployment's `metadata.logsPermissions`; Genesis deployments
accepted through peer sync are eligible too. Per-key and list `/values*` and `/players*`
operations probe the resolved deployment by primary/unique key on every
request; redeployment without the wallet revokes that grant. Collaborator
access excludes clears, `/env*` and `/usage*`.
`GET /world-storage/collaborator` is a rare, user-initiated, self-scoped listing.
It derives membership at read time through `worlds.logs_permissions_decoded`, with no
stored projection. The partial GIN `world_scenes_logs_permissions_decoded_idx` covers
local world scenes; `deployments_scene_v_logs_permissions_decoded_idx` covers live
Genesis scenes (content stores metadata as `{"v": metadata}`, so it indexes
`entity_metadata -> 'v' -> 'logsPermissions'`), followed by an `active_pointers_entity_id_idx` probe per match.
Superseded Genesis rows leave the index. One statement counts and pages the
matches by `deployed_at DESC, scene_id` with `LIMIT/OFFSET`.
The function decodes JSON escapes as `JSON.parse` does and leaves out an entry
carrying `\u0000` or a surrogate escape (no address), so no stored JSON value
can fail an insert through an index. It reads the escapes as Unicode, so the database
must use the `UTF8` server encoding (the one `catalyst` supports): under another
encoding a non-ASCII escape would fail the insert or the index build. `schema apply`
and `schema migrate` check the server encoding before any schema changes. A database stamped before it keeps the
superseded `worlds.logs_permissions` and its two indexes, and a database migrated
before the `v` path keeps `deployments_scene_logs_permissions_decoded_idx` on the
unwrapped path; `catalyst schema status` reports none of them. Their release drops
them. Run it with the administrative role, after `catalyst schema migrate` created
the decoded function and its current indexes and every replica runs a binary that
queries them (an older `serve` calls the old
function from its storage grant and `GET /collaborator`, which fail after the
drop); it refuses a database without the decoded function and both its indexes
built and valid, and drops the old indexes concurrently, outside a transaction
(rerun it if interrupted):

```sh
psql "$DATABASE_URL" -X -f schemas/releases/worlds-logs-permissions-retired.sql
```

The object pass builds `deployments_scene_v_logs_permissions_decoded_idx` on
`content.deployments` in the migrate transaction, not concurrently, so writes to
that table wait for the build (unmeasured on production). To build it outside
that window, run beforehand, with the same definition as `schemas/20_worlds.sql`
(the function first, then the index, which the object pass then skips):

```sql
CREATE FUNCTION worlds.logs_permissions_decoded(text) ... ; -- as in schemas/20_worlds.sql
CREATE INDEX CONCURRENTLY deployments_scene_v_logs_permissions_decoded_idx
    ON content.deployments
    USING gin (worlds.logs_permissions_decoded((entity_metadata -> 'v' -> 'logsPermissions')::text))
    WHERE entity_type = 'scene' AND deleter_deployment IS NULL;
```

A failed concurrent build leaves an invalid index of that name: drop it before
retrying.
Expected traffic is low; measured dataset sizes, query timings and index write
costs must be recorded in the task report.

Genesis collaborator grants also require the configured LAND index to be
complete and fresh. One shared SQL predicate checks the entire scene footprint
for both request authorization and listing, before counting and pagination.
For each parcel, indexed token-history probes select the latest LAND transfer,
estate membership change, and current estate's transfer by block/log position.
Missing ownership or required event timestamps fail closed. Approval and
operator changes do not change this ownership boundary. Transfer away and back
still revokes the old deployment's grant.

The predicate uses the fresh published fold while unrelated events are being
ingested. A relevant LAND transfer, estate membership event or current estate
transfer beyond that published block denies the affected footprint until
publication; approval churn and unrelated parcels do not cause a global
collaborator outage. Publication timestamps and ordinary LAND readiness use
the database clock; the status response observes the cursor and that clock
together. Both
request and listing SQL gate the history function behind a `CASE` membership
check, so a wallet absent from `logsPermissions` does not pay for that probe.

Timestamp repair runs after live ingest and ownership publication, consuming
only the remaining request budget within a 30-second deadline and applying
multiple batches of up to 100 distinct blocks. Cancellation or the deadline
retains committed repair progress. Rejected or partial batches fall back to
counted single-header calls, with periodic batch probes so a transient fault
does not disable batching until restart. An unresolved or hash-mismatched
block stops the live cursor at the preceding verified prefix. The repair due-set and updates are scoped to
the configured LAND/Estate registries. Unknown legacy timestamps keep the
collaborator readiness gate false until repair completes; ordinary ownership
publication remains independent. Verify upgrade lock behavior and backlog estimates before claiming readiness.

The immutable signed entity timestamp minus the protocol's 15-minute maximum
future skew must be strictly later than every relevant ownership event. No
request-time baseline, receipt timestamp, metadata refresh or peer replay
renews the grant. This conservative rule assumes source deployment validation
and ordinary agreement between source-node and chain clocks. A deployment
timestamped within 15 minutes after an ownership change cannot restore the
grant: another deployment with a later signed timestamp is required. Waiting
alone does not restore that old entity.
Unavailable LAND history affects this collaborator grant only; independent
owner, player and scene-server grants retain their own authorization rules.

Genesis scenes need a valid scope too. Use one permission core with explicit
owner/player/host operations. Guests get scoped storage capabilities, never SQL
access or other scenes' environment values. Mirroring cannot overwrite local
saves or grant host authority. Keep live CRDT/tick state in the scene runtime;
persist only what the restart contract requires. Test cross-scene/player
isolation, redeploy, revocation and restart.

A Genesis scene's storage scope (realm `main`) is its effective base
parcel: the declared `metadata.scene.base` when it is one of the scene's parcels,
else its least parcel. The resolver reads it at `entity_metadata -> 'v'`, where
content stores the metadata as `{"v": metadata}`.

Places owns one active identity row per world scene, explicitly bound to its
current `(world_name, entity_id)` deployment. Worlds calls the Places identity
writer in the deployment transaction under the world row lock; storage and
scene discovery resolve that same binding. Catalogue refreshes never mint or
retire identities. Inactive rows retain the UUID but clear the deployment link,
so retained storage does not become reachable from a replacement scene. No
foreign key ties retained identities to replaceable deployment rows; the
transactional writer and partial unique deployment index enforce the binding.
The unique partial `(world_name, entity_id) WHERE active` index enforces one
active place per deployment and serves exact deployment lookups. Its leading
`world_name` column bounds overlap probes and retirement sweeps to the active
scenes in that world (expected up to a few hundred).
World quotas and usage exclude recorded retired identities, and exclude the
parked legacy `world` bucket once that world has an active identity; unknown
other legacy scopes still count. Storage rows remain retained and inaccessible
through new scene scopes.

The partial `world_scene_place_retired_identity_idx` on
`(world_name, (identity::text)) WHERE NOT active` bounds the quota exclusion to
retired identities in the requested world. It keeps the UUID-to-text comparison:
legacy namespaces need not parse as UUIDs. The object pass blocks writes to the table until the migration transaction
commits. For a concurrent build ahead of migration, use the definition from
`schemas/21_world_scene_places.sql` and verify both `pg_index.indisvalid` and
`pg_get_indexdef(indexrelid)`. Migration, bootstrap and status check only the
name. Drop and rebuild any invalid or mismatched index before migration.
See the [quota plan measurements](METRICS.md#wallet-presence-and-world-quota-lookups).

The world discovery listing remains one aggregate per world. Scene listings and
place detail read the shared identities joined to active deployments; neither
adds scene rows to the aggregate catalogue. Upstream mirrored catalogue IDs
remain external IDs, never storage authority.

World publication, undeployment, settings (including spawn), access and block
edits, and owner reconciliation mark one row in `explore.world_place_updates`
in the source transaction.
This relation holds at most one pending row per changed world. Coalescing takes
the pending row's lock without losing its original queue position, so a worker
cannot consume a mark before its source update commits. The leased
`places-derive` job takes up to 64 oldest entries with `SKIP LOCKED`.
Full batches are followed immediately by another check. Partial or empty
batches resume the two-second interval. The update or removal of the
aggregate and the consumption of its mark commit together. The worker reads
world and scene rows without taking row locks. A failed refresh rolls back
both effects. Consecutive refresh failures back off to at most 30 seconds.
A full reconciliation runs at its configured interval and can
delay processing queued edits while it runs. The local projection and mirror
upserts of worlds share an advisory transaction lock. The mirror checks for
local authority after acquiring the lock, so it cannot reinsert a world
displaced by the local projection. The lock also orders work during lease changes.

The `poi` category of a derived place (`explore.place.categories`, rows with
`raw.source = 'content'`) has one source, the served points-of-interest list
(`explore_api.lists` united with the `explore_api.lists_local` overlay), and one
writer, `places::poi::sync`: after each full derive pass and in the daily leased
`places-poi-category` job, one transaction appends `poi` to the enabled, non-world
derived rows whose `raw->'positions'` contain a listed parcel (one
`@> ANY(jsonb[])` probe per value) and removes it from those that contain none.
The addition reads `place_positions_path_gin` (a bitmap index scan on
`@> ANY`); the removal asks for rows that match no probe, which no index
answers, so it scans the table. Both statements match only rows that
change, so a settled pass writes nothing. While `explore_api.lists` holds no
`pois` rows the removal is skipped, so the overlay alone only adds. The
derive upsert keeps a `poi` a row holds and never takes it from scene tags.

The old `worlds.world_scene_identity` table is a frozen upgrade source only: creating
the new Places relation copies its UUIDs and retained records during object
creation. This is once per creation, not once for the lifetime of a database:
never drop/recreate the authoritative relation to recover it, because that
would replay the stale legacy snapshot. Existing storage keys are not rewritten,
and migration `0010` stays byte-for-byte stable.

**SQL-level dependency:** Places discovery joins `worlds.world_scenes` and
`worlds.worlds`; Places identity retirement probes `worlds.world_scenes` for
the exact current deployment. Worlds owns those source rows and invokes the
Places identity writer within the same transaction. These cross-schema reads
are part of the shared database contract, independent of Rust crate imports.
The Rust module-DAG check does not inspect SQL and cannot prove these data
dependencies absent. Keep column/visibility and lifecycle changes coordinated
across both domains; no reverse Rust crate dependency or internal HTTP call is
introduced.

Preserve the reviewed method, path, scope and query authorization contract for scene-host storage requests. Handle security acceptance through the private review workflow.

Single world and player storage values read their scoped primary-key row on every
request. An acknowledged write, delete, namespace clear or player clear is visible
on a subsequent read through any replica using the shared database. Missing values
are not retained. SQL errors remain errors, including after a successful prior
read. The `STORAGE_CACHE_*` configuration keys remain accepted for rolling
configuration compatibility but do not enable a value cache. Environment values,
listings and scope authorization retain their own existing SQL contracts.

Permission-source outages deliberately return 503 instead of upstream's 401,
without granting access. Transient permission/RPC outages carry
`Retry-After: 1`. The header is a minimum retry delay, not a promise
that capacity has recovered; clients should use backoff for repeated failures.
Unsupported EIP-1654 validation requires configuration and carries no timed
retry instruction. `ENCRYPTION_KEY` is required: `serve` refuses to start
without it. This is an intentional wire divergence, not a claim of identical
error responses.

A storage export (`POST /world-storage/exports`) holds one pooled connection
while reading and serializing world rows and then player rows, never env. The
read-only transaction ends before the final gzip trailer is sent; cancellation,
the export deadline and the raw-size cap bound interrupted producers. `EXPORT_MAX_CONCURRENT_PER_POD` (5) bounds them per
`serve` process and must stay well under `PG_POOL_SIZE` (60): at most a
twelfth of the pool by default, so the request handlers keep the rest. The
caps are per process, as upstream's are per pod.

`export::produce` is rare and user-initiated. Its two row streams use the
namespace primary-key prefix in key order: `world_storage`, then
`player_storage` by `player_address, key`, in one read-only repeatable-read
transaction. As upstream, admission answers 200 and starts both the scene
cooldown and the `EXPORT_TIMEOUT_SECONDS` timer before any database work; the
producer then acquires the connection, owning it and its concurrency slot. A
connection, snapshot or query failure after the headers cuts the stream (an
HTTP body error, never a valid gzip trailer) and still consumes the cooldown.
The timer bounds acquisition, SQL and channel backpressure; dropping the body
cancels the producer. Completion uses a separate channel, so a failure or
panic cannot masquerade as successful HTTP EOF. Transaction-local
`statement_timeout` and `idle_in_transaction_session_timeout` are
`PG_COMPONENT_STREAM_QUERY_TIMEOUT` (120000 ms; 0 disables them) and reset
before pool reuse. The export settings take any value, as upstream's: a zero
concurrency cap answers every export 429, a zero timeout or size cap aborts
every stream, and a timeout too large to represent sets no deadline.
Optional selections are
`key = ANY` / `player_address = ANY` filters on that prefix. Not measured:
a scene at its quota (10 MB world plus 1 MB per player).

Scene-host storage requests sign the pathname, allowing `Storage.getValues`
listing queries. Verification still binds the method and declared storage mount;
the unsigned-query trade-off requires security acceptance.

Comms (`services/catalyst/comms`) uses the worlds/content identities and world
permission decisions through shared queries and local calls. World permissions
keep one authoritative representation; social keeps message/call membership
and privacy; comms enforces them and owns its connection/assignment lifecycle.
Persist ACLs, bans and assignment/fencing state needed for recovery under
their owning domains; live connections, presence and media follow the
transport's lifecycle. Presence is not proof of permission. Resolve room
identity from the same active deployment for both clients and authoritative
hosts. Permission revocation must also take effect in the running room, not
merely change a row. Preserve host identity and publish/subscribe grant
distinctions. Test shared-room joins, denied joins, revocation and reconnect
against the real transport.

Selected room ownership uses the existing `social.archipelago_v4_assignments`
realm primary key and global connection-epoch sequence on the shared pool. Signaling
registration writes no owner row. Expected work is one candidate allocation per
changed eligible legacy transport, indexed single-wallet ownership reads, and
conditional claim, renewal and assignment publication for the positively selected
Pulse identity. Steady owned renewal is due after 30 seconds; the lease lapses after
90 seconds. Native selection requires no signaling socket. Maintenance retries unknown,
borrowed, conflicting or unfinished targets after five seconds; healthy exact owned
targets become due 30 seconds after a confirmed local renewal. Each attempt can perform
Pulse positive and retirement requests plus wallet-before-realm SQL settlement, even
when an old source no longer responds. Due targets rotate in bounded batches refilled
on capacity notifications, independently of the one-second fallback wake. Maintenance
has at most 128 queued/running items, 128 lifetime mutation credits and 16 running
items within the shared 1,024-credit, 32-running queue. Cold hint-only work may hold
at most 112 maintenance items and lifetime credits and run eight tasks; known-owned
or unfinished targets use the remaining maintenance reserve and run before cold
ready lanes. Each class has its own rotating due cursor. Event and durable takeover
lanes run first without overtaking earlier work in the same wallet. Uncertain SQL
keeps its credit after its waiter ends. These are workload and memory bounds, not
measured throughput or a guarantee of renewal capacity under slow dependencies.

The wallet safety lock precedes the realm row lock; no broker, policy or media await
runs inside that SQL transaction. A fresh foreign row cannot be replaced from an
epoch comparison alone. Known exact predecessors and lapsed rows can transition;
fresh external same-session bindings are read-only. Uncertain mutations retain their
before/after row identities, assignment digest and admission work credit until a
locked conditional read settles them. No reset, predecessor restoration, broad
wallet release, assignment index or per-service pool is required.
An explicit Pulse no-selected-owner proof can retire a local retry slot only after
the same wallet-before-realm read has settled any uncertain mutation and its work
credit. The exact desired generation, selected identity and outstanding operations
must still match. Retirement performs no realm mutation or release; known settled
ownership ceases renewal under the existing lease, and foreign rows remain intact.

`social.pulse_authority_generation` holds one deployment-audience primary-key row:
positive sequence epoch, UUID source incarnation and naive UTC update timestamp.
The root Pulse process alone writes it on fresh acquisition of the existing session
lease; assignments and takeovers remain in Pulse memory. Gatekeeper reads the row
through its existing pool and takes `FOR SHARE` before wallet/realm mutations and
credential authorization. A successor commit is the authority cutover. The row does
not expire or need renewal updates, avoiding contention with selected transactions.
Separate exact-stamp, single-use mint and final-delivery permissions have an original
two-second deadline including pool acquisition; neither can be renewed from a stale
source after cutover. Already issued credentials retain their existing validity.

One bounded immutable source-specific view discovers unchanged native targets after
restart or dropped hints. At most 49,146 targets use a canonical JSON array below
8 MiB, with 256 entries per reply below 64 KiB; these are encoding limits, not measured
heap or throughput. Two readers share the same live view. A complete current view is
required before retirement of known older epochs, followed by operation-grant expiry,
exact uncertain-SQL settlement and outstanding-handle checks. Unregistered historical
sources cannot be forgotten from UUID inequality. Retirement does not write foreign
assignment rows or discard independently retained cleanup/takeover obligations.
Wallets present in the sorted complete current view retain their exact previous slots
until reseeding; absent old wallets can still retire to free bounded capacity.

This metadata is local authority, not mirrored catalogue state. Restore with writers
stopped and admissions closed, then acquire a fresh UUID/epoch before reopening.
Restoring the row is not permission to reuse a pre-restore capability. The dev trades
snapshot contains only its explicit shop tables, and content snapshots contain only
content projections. The audience primary key serves all control reads/writes; no
secondary index or assignment checkpoint is added.

World allow-lists admit explicit access wallets and members of listed active,
unsuspended communities who are not banned. Admission probes
`worlds.world_access_communities` with `social.community_members` and
`social.community_bans`; their primary keys cover the world/member lookups.
`world_access_communities_community_idx` finds affected worlds by community
for leave, kick, ban, suspension, deletion and mirror-deactivation cleanup.
Expected scale is thousands of grants and tens of room joins per second;
these are estimates, not measured throughput.

## Queries, ingest and derived state

The `/social-api` gateway reads `HTTP_MAX_REQUEST_BODY_BYTES` at startup: the
default is 1 MiB and the accepted range is an integer from 1 byte through 16 MiB.
A declared oversize receives a plain 413 before auth or routing, with the actual
response CORS headers and `Connection: close`. Social handlers defer body reads
until their existing auth gate and count streamed bytes against this cap. The
source schema boundary returns its own 400 for a failed read; multipart and raw
mute readers retain the source generic 500 for a global stream overflow.
The independent multipart total remains 1 MiB, even with a larger HTTP cap;
thumbnail bytes have a separate 1 KiB through 500 KiB range. A multipart limit
failure returns 400. The process's existing outer drain still handles bodies
dropped without a handler read, under its shared upload budget; per-social
unread-stream limiting and close timing remain outside these consumed-body
checks. Other domains keep their existing body and drain policy.

Community and friendship producers write native notification rows through the
existing SQL pool. Notification insertion also creates the email delivery row;
the existing delivery worker owns email attempts. Community recipients follow
membership and subscription opt-outs. These producers do not publish an AWS
event or depend on an external notifications worker. Failure behavior at each
producer remains explicit: best-effort community/friendship notifications do
not undo their preceding mutation; referral grant and accepted notification
are one transaction.

Native ended-event metrics live in Social. `social.event_ended_occurrences`
records one immutable fact per `(event_id, occurrence_start)`; its RSVP count
comes from explicit local attendance, and its community must resolve to an
active, unsuspended local community. The fact and community metric contribution
commit together. Removing a catalogue event does not erase facts; deleting a community removes its aggregate. The first scan starts at
activation and does not import historical endings. Each subsequent pass reconciles
currently ended occurrences against the immutable fact keys. Duration-only edits
that move an end behind an earlier scan are reconsidered. A DTSTART or recurrence
change records a private database-clock cutoff in the authoring transaction.
Unchanged eligible starts shared by the old and new materialized schedules
remain eligible, including live occurrences and deferred endings. A private
lookup stores only those pre-edit starts still in the current schedule, bounded
by that schedule rather than growing across edits. Newly introduced backdated
starts cannot contribute. Creation and each transition into approved state start
an eligibility window using the database clock: already-ended occurrences are
excluded, while an already eligible occurrence still in progress is retained.
Thus a late first submission counts its ongoing occurrence without importing
historical attendance, and later approval cannot backfill endings from pending
review or resurrect a newly backdated schedule identity. These keys
are excluded from the public event projection and notification snapshots.
Existing immutable facts remain intact. Ordinary
owners must obtain moderation again after changing dates or durations. Recovery
is limited to the latest 30 days: older unrecorded endings require a separate
backfill, and existing immutable facts remain untouched. The approved
`(finish_at,id)` index prefilters series before date expansion; attendance and
community resolution occur after the candidate LIMIT. Each pass handles
at most 100 occurrences with transaction-local statement and lock timeouts and
an independent scan budget, so metric contention cannot stop notification
delivery. Expected workload is one periodic scan per minute; throughput at
production catalogue size remains unmeasured.

The optional event moderation webhook uses an Explore-owned transactional
outbox with public labels and moderation reasons only. Delivery is at least
once, bounded to six attempts with five-second HTTP timeouts, and starts at its
first capture cutoff, written atomically with the intent using the database clock.
Exhausted delivery attempts remain distinct from successful completion. A creator
can enqueue at most two edited notices per rolling minute; unsent edits
coalesce per event. Every submission retains its own durable alert. Approvals,
rejections and deletions precede all submissions, and submissions precede edits;
submission volume therefore cannot delay operator moderation alerts. Deployment configuration supplies the secret endpoint;
operator writes and deployment posture gate outbound delivery. Unconfigured or
operator-write-disabled authoring captures no webhook intent. The same worker
performs bounded cleanup even when its endpoint is disabled: at most 1000 rows
per pass, with a one-second client budget and transaction-local statement/lock
timeouts. Completed and exhausted rows are retained for 30 days, as is legacy
history before activation; eligible unfinished retries and the rolling-minute
edit throttle window are preserved. `(created_at,id)` supports retention order. Migration `0018` adds missing creator
and edit-bucket columns on earlier shared development layouts without removing
intents, and the object pass recreates the changed due/creator indexes.

Event notification delivery is owned by Social in
`social.event_notification_intents`. Explore inserts an event transition snapshot
through qualified SQL in the same transaction as the event change; Social owns
recipient progress and completion. This shared-database edge has no reverse Rust
dependency or internal HTTP transport. No event foreign key is used: committed
host notices must survive removal of a mirrored catalogue row.

The lifecycle scanner considers live occurrences in a rolling one-hour catch-up
window with a local audience, including on first deployment. Separate scan
budgets prevent reminder work from starving starts. Stable occurrence keys and a unique queue index
deduplicate repeated scans, including late approvals and equal due times. A
recipient page commits its cursor with notification and email-outbox inserts.
Completed queue rows have 30-day retention, exceeding the catch-up window;
bounded cleanup retains unfinished work. Stale reminders and ended occurrences
are suppressed before delivery. Cleanup has a bounded opportunity before dispatch,
including when there is a backlog. Claims rotate queue order durably before page
work; transaction-local database timeouts bound slow queries and lock waits.
Recipient branches are bounded before merging the page. Notification timestamps
use the delivery clock so incremental polling sees catch-up deliveries; source
timing remains in metadata. The worker uses a five-second dispatch budget rather than a
fixed number of audience pages. Independent three-second scan budgets and
two-second scan statement timeouts allow more time for catalogue discovery than
for recipient pages. Scan timeouts and budget exhaustion emit error-level
diagnostics without activating job backoff; other scan failures reach job error
reporting after dispatch. Cleanup failures and budget exhaustion emit error-level
diagnostics without stopping delivery. Committed stale or
obsolete suppression logs the intent and reason, including expiry after lock
contention. Community opt-out UUIDs are canonicalized on write and lookup;
event and community delivery recognize existing non-canonical UUID scopes too.
Lookup binds optional UUID parameters parsed in Rust, preserving opaque legacy
scope IDs without relying on guarded casts of SQL parameters.
All six event notice kinds use one `(address, broadcast_key)` per event and
type. A repeated notice refreshes only when `metadata.occurredAt` is strictly
newer; equal source times keep the first payload. Visibility and read state stay
as first stored, and only a new row creates a delivery. Notification rows remain
the durable deduplication evidence after intent and terminal delivery cleanup.
Runtime and the notification import hold the same transaction locks through
historical identity adoption and upsert. Each wallet maps to one of 256 buckets:
`(1163284052, (hashtextextended(address, 0) & 255)::integer)` in PostgreSQL's
two-integer advisory namespace. Distinct buckets are locked in numeric order,
bounding retained event locks at 256 even during whole-transaction dry runs. An existing keyed carrier
wins; otherwise the earliest exact native event match retains its ID. Existing
historical duplicates are not deleted. The import also recognizes exact source
IDs, retains event keys and never creates email deliveries.

History adoption performs up to 100 wallet/type/event probes per recipient page.
`notifications_event_history_idx` indexes only unkeyed rows with an eventId, in
wallet/type/event and creation order. New carriers leave the partial index;
unrelated notices without that field do not enter it. The index is a new object
installed by the schema object pass on existing databases, without a reset.

Catalogue-scale capacity is not established by
bounded result sizes alone. See the
[event notification ADR](docs/adr/2026-11-01-event-notification-delivery.md).

Event RSVP state in `explore.event_attendance_local` is authoritative for that
wallet: cancellation markers override mirrored attendee previews in reads,
personal filters and attendee listings, and survive mirror refreshes. Counts
apply a signed local delta to the mirrored aggregate, deduplicating wallets
known in the mirrored preview. The preview is incomplete: an additional local
going wallet may already be included in the upstream aggregate. Without an
authoritative upstream membership list, the combined total remains an estimate;
it does not guarantee exact deduplication outside the known preview. Local-only
events do not have this ambiguity.
The read projection materializes the normalized preview once per event row and
excludes SQL-null preview entries. Local membership probes retain the
`event_attendance_local` primary-key lookup; cancellation and going deltas share
that preview instead of expanding its JSON separately for every local RSVP.

The Events import records the exact timestamp and payload it wrote in
`dcl_migration.event_attendance_loaded`, keyed by event and signer. Its whole-set
attendance reconciliation deletes an upstream-missing row only while it still
has that imported `going` state, timestamp and payload. Later local changes and
unrecorded local rows are retained; an empty source requires explicit approval
through the importer's `--allow-empty` option. Pre-ledger imported rows already
missing upstream require an earlier authoritative export before activation;
current rows alone do not establish their origin. The notification import needs
a full restart from retained source history to repair older missing event keys.
Missing source notice identities likewise require earlier export evidence.

Event authoring distinguishes generated posters from explicit images and clears
inside the existing event document. Generated images may follow location
changes; an explicit clear must survive later edits. Missing profile or place
lookups must not erase stored facts on an unrelated edit. Location-derived facts
must be refreshed or cleared when their source location changes. This metadata
does not establish owner identity or grant permissions. Existing nonempty posters
without authoring provenance remain explicit: their source cannot be inferred
reliably from the URL alone. There is no historical provenance backfill.
The internal `_image_source` key can travel with raw document copies. Public API
and export paths must use an explicit field projection instead of publishing the
stored document unfiltered. `EventRecord` omits this key, and notification
snapshots use their own allowlist.

For Shop: keep explicit asset/chain/order identities, separate accounting
facts from rebuildable projections, bound reconciliation, use exact currency
units, reserve atomically with external work outside the transaction. The
MANA-only LAND/resale rule holds through authorization and settlement; a
stored client-supplied sale category never establishes eligibility.

- Share the pool and use qualified SQL joins. Return the fields the consumer
  needs; avoid per-result round trips. Preserve API ordering, collation,
  pagination and empty/error distinctions when moving Rust work into SQL.
- Keep the bounded `UNNEST` ingest and deterministic pointer locks. Bound bytes
  and transaction duration as well as entity count; measure pool and lock
  waits under reads. Advance durable progress only after data or its retry
  record is durable; keep duplicate/out-of-order/resume tests.
- Poll indexed, bounded due sets for retries, mirrors and notification
  delivery. Keep exhausted-row cleanup and no-auth behavior explicit. With
  multiple workers, use a short atomic claim with lease/recovery semantics; do
  network work outside the transaction; preserve idempotency on redelivery.
- Give every cached or materialized result a source, freshness budget,
  invalidation and rebuild path. Notifications may wake a reader; durable
  delivery needs a transactional record and a resumable consumer. Keep
  triggers small and count their cost in ingest measurements.
- Each index names its query or integrity constraint in the SQL comment beside
  it. Match filter, sort, expression and keyset tie-breaker; check the actual
  prepared plan. Measure storage/WAL/update cost before adding or removing an
  index; a tiny lab run with zero scans is not evidence to remove one.
  Partial-index predicates match the query; current time belongs in the
  due-work query, never in a moving `now()` index predicate.
- Prefer stable keyset pagination for new feeds and mirror scans; keep
  required offset APIs. Define tie-breaking, replay windows and deletion
  handling; a cursor alone does not give snapshot consistency.

### Content pointer-changes read horizon

`GET /pointer-changes` pages `content.deployments` by `local_timestamp` (or
`entity_timestamp`) with a `(timestamp, lower(entity_id))` keyset; peers resume
from the newest row they saw. `local_timestamp` is the writing transaction's
`now()`, its start, fixed before the writer waits on the store lock and the
pointer locks, so writers on several processes commit out of timestamp order.
Invariant: a page never serves a row stamped after one that may still commit.
Before the page query, in its own statement (as part of the same statement
the page's snapshot would come first and a commit between the two would be
missed by both), `content::read_horizon::writer_horizon` takes the oldest
`xact_start` in `pg_stat_activity` among the database's client backends that
are younger than 120 s, hold or await the store lock's shared side, or hold
`RowExclusiveLock` on `content.deployments`; the page then serves only rows
with `local_timestamp` at or before a millisecond before it, or before now with
none open. `filters.to`, the `next` link and `moreData` stay those of the
capped rows, so a reader paging by `local_timestamp` gets a row past the
horizon on a later poll and never skips it. The guarantee covers
`local_timestamp` paging only. The cap applies to an `entity_timestamp` page as
well, but the signer sets that timestamp, so a deployment can arrive at any
time with one behind a reader's cursor; paging by it can still skip rows.

The pool is shared with every area's jobs, several of which keep a transaction
open for many minutes (statement timeouts up to an hour), and with migrations
and sessions left idle in a transaction (ended by the pool's 30 s
`idle_in_transaction_session_timeout`). Counting every transaction, as the
snapshot generator's horizon does, would stall the feed for as long as the
longest of them. Every writer of a deployment row requests the store lock
within two statements of `BEGIN`, so the 120 s grace covers the moment before
its lock shows in `pg_locks`. Until that request nothing marks a transaction
as a writer: every area shares the pool and its role with no
`application_name`, and a writer's last statement is `BEGIN` or `SET LOCAL
lock_timeout`, so neither the session nor the query text tells it apart. The
grace therefore counts any young transaction on the database. Freshness cost
for feed consumers: a deployment reaches `/pointer-changes` up to 120 s after
it commits while any other transaction of that age is open, typically well
under that, as request transactions last milliseconds; a peer that polls
every few seconds sees new deployments that much later. The other holders
of the store lock's shared side (world deploys and mirror passes, builder
blob writes, the profile-render repair) commit a few database statements
after taking it. The horizon never trails the database clock by
more than 10 minutes: a writer open longer than that (every writer statement
runs under the 60 s `statement_timeout`) is passed, and a reader paging by
`local_timestamp` can skip its rows until its next full resync. The trade-off favours
a moving feed over that skip. A long deleter repair, which updates
`content.deployments` in one transaction, holds the feed back for its duration
up to that bound. `content_pointer_changes_horizon_lag_seconds` reports the
last lag, and a warning (at most once a minute) names a horizon held past the
grace or cut at the bound. `xact_start` is visible only for sessions of the
reading role, or to a role with `pg_read_all_stats`; every writer runs as the
pool's role. The horizon read is one scan of `pg_stat_activity` and
`pg_locks` per page request, which the 5 s deployments memo shares across
identical polls.

The anonymous Registry `GET /denylist` feed reads `content.denylist` through the
existing content pool: `id`, `added_by` and `added_at`, ordered newest first.
Expected lists contain hundreds of rows; the read checks overflow at 100,001 rows
and refuses lists above 100,000. Besides console edits, one bulk write fills the
table: the one-off `catalyst content import-denylist` of the old content
server's denylist file at cutover, which writes one batched insert and one
batched `ops.admin_audit` insert under a table lock that refuses to pass 100,000
rows. The shared Explore API state retains local rows for five seconds and
coalesces concurrent refreshes. Database failures are retained for the same
interval and return 500; a failed refresh never serves an expired successful
list. Operator edits become visible on the next read after expiry, and process
restart rebuilds on demand. Source moderation responses are validated on every
request and never cached here. Merge and serialization remain per-request work;
the cache bounds table-read frequency, not total endpoint CPU or response bytes.
No table, index or pool is added. The public feed intentionally publishes every
local id kind and `added_by` as the operator's `created_by` wallet.

The public What's On calendar caches completed, parsed catalogue responses
for 30 seconds in each Sites process. Its key is the catalogue base, search,
recurrence selector and exact date window; catalogue page offsets and accounts
are not inputs. At most eight entries of up to 500 records are retained, with
expired and least-recently-used entries evicted on reads. Parsed responses
retain malformed-row counts so a damaged record does not bypass the cache. Concurrent reads of one key share one upstream request with
an independent five-second budget; each request can cancel only its own wait.
At most eight shared reads run at once; a new key at capacity fails retryably.
Failed or timed-out reads are not retained, and process restart rebuilds from
the events API. Page views reuse the same calendar read within the freshness
budget while live/catalogue reads stay uncached.

## Measurement and acceptance

Use read-only PostgreSQL catalogue and statistics queries through psql for a
baseline (for example `pg_stat_user_tables` and `pg_stat_user_indexes`). Capture
a before/after pair over the same workload window; counters are cumulative and
row counts are estimates. For a
query/layout change record revision, PostgreSQL version, hardware, dataset
size/distribution, concurrency, cache state, query/parameters, repeated
p50/p95/p99, throughput and resource cost. Use `EXPLAIN (ANALYZE, BUFFERS,
WAL, SETTINGS)`; `ANALYZE` executes, so measure writes on a disposable
database. Buffer hits are not CPU cache hits. Before accepting a slice, prove
wire, authorization, concurrency and recovery behavior and state the
improvement and trade-off; smoke-scale bootstrap runs are not benchmarks.
Record missing measurements explicitly.

## Bootstrap, schema versions and local writes

`catalyst schema apply` bootstraps `catalyst` from the binary's rendering of
`schemas/`; it never replays third-party schema histories or dumps. Startup
verifies schema identity and version and fails clearly on a mismatch; it never
resets persistent data. Drop and re-apply disposable development databases. A
database holding local authority changes only through a data-safe release
(record the data-safe release procedure and evidence in the task report): additive steps under
`schemas/migrations/` applied once by `catalyst schema migrate`; anything that
drops, renames or retypes is its own reviewed release under `schemas/releases/`.
After the steps, the object pass creates every object of `schemas/` the
database lacks and re-creates each view it has in place, so a column a step
adds reaches the view; a view change that drops, renames or retypes a column
is a release, because the replacement refuses it.

The binary requires schema version 3. Stop all writers, pollers and administrative
write paths, and verify a backup restore before a release. A version-1 database
first takes `schemas/releases/v2-shop-schema.sql`, then a compatible version-2
binary runs `catalyst schema migrate` and `catalyst schema status`. Do not use the
version-3 binary to prepare version 2 or edit `meta.schema_steps` to bypass
preparation.

The Social voice release accepts shipped main version 2 without historical step
`0020_social_voice_notifications` or its retired objects, and genuinely prepared
version 2 with that step's matching real receipt and complete legacy layout.
`catalyst schema status` exits 5 on such a database. After verifying a backup
restore and with every writer stopped, the version-3 binary applies the release
and the additive steps in one transaction, with no statement timeout:

```sh
catalyst schema migrate --release
catalyst schema status
```

`--release` refuses while any other client session is connected to the database,
including sessions of roles whose activity the migrator cannot read, and reports
their count and application names; it changes nothing then. Server processes
without a role, such as autovacuum workers, are not sessions and do not block it.
Background workers that run as another role, such as parallel workers,
logical-replication workers and logical WAL senders, still count and block it.
It is a best-effort guard: the release locks its own tables, not every table.
A connection pooler or monitoring agent that holds sessions open also blocks it.
Exit 5 reflects the stamp only; the release's own checks (mixed layout,
receipts, destination, pending wallets) can still refuse it inside the
transaction. A database already at version 3 takes the plain migrate.
The binary embeds `schemas/releases/v3-private-voice-pending.sql` with its includes
(`db::RELEASE_SQL`). The same file still runs through psql, followed by
`catalyst schema migrate`:

```sh
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f schemas/releases/v3-private-voice-pending.sql
catalyst schema migrate
```

Keep every writer stopped through either sequence. The release refuses mixed
layouts, changed receipt hashes and a pre-existing destination. It audits pending
wallets across both roles and refuses overlapping or non-normalized pending state.
The explore parity layout (step `0029_explore_parity`) moves event moderation notices
into the shared outbox `explore.moderation_hooks`; the earlier tables
`explore.event_moderation_hooks`, `explore.event_moderation_hook_activation` and
`explore.event_upcoming_hooks` are retired by their own release. Run it once, with the
administrative role, after every replica runs a binary with the outbox and `catalyst
schema migrate` has recorded step `0029_explore_parity`; it refuses to run earlier:

```sh
psql "$DATABASE_URL" -X -f schemas/releases/explore-retired-hook-tables.sql
```

Until it runs, every pass of the `moderation-hook` job first moves the pending rows of
the old events table into the outbox, so the release finds few or none; it moves the
rest in the same transaction, keeps the earlier of the two activation instants and
drops delivered and dead-letter rows with the tables. The drop is not reversible: a
rollback restores the matching backup. Do not reset a database.

The canonical future definitions live once under `schemas/releases/v3/`; the
compatible version-3 build explicitly enrolls them in the single fresh bootstrap.
A version-2 build does not discover that nested directory. Merging dormant
release artifacts does not activate version 3 or establish cutover readiness.
In one transaction the release creates the canonical exact-key notification relation,
preserves prepared legacy generations and TTLs, verifies the backfill both ways,
retires the legacy layout when present, creates the canonical caller/callee
indexes, drops the former uniqueness constraints and stamps version 3 last. It
neither renews expired facts nor rewrites a call or participant. Legacy UUID
columns have already lost raw identifier spelling: their backfill uses `id::text`
and cannot reconstruct historical aliases.

Run the current `schema migrate` for the remaining additive layout, and verify a
clean schema status before traffic resumes. On shipped main version 2, step
`0021_social_referral_lifecycle` adds `referral_progress.id` with a volatile
default: PostgreSQL rewrites the table and builds its unique index under ACCESS
EXCLUSIVE and mints one id per existing row (see METRICS.md for a measured size).
Its other columns take constant defaults or are nullable, and step
`0023_social_referral_pending_reward` adds two nullable columns without a rewrite.
`0024_social_referral_reward_receipt` adds nullable claim, response and retry
columns, imports confirmed `reward_paid` receipts without losing notification
completion, and quarantines older uncertain pending rewards. The backfill touches
only paid or pending rewards. `0030_explore_read_columns` adds the stored read
columns of `explore.place`, `explore.place_world_local` and `explore.event` in
one `ALTER TABLE` per table, so each table is rewritten once: 0.96 s, 0.91 s and
0.14 s on 10,008, 10,008 and 3,011 rows, where one statement per column took
2.38 s, 2.07 s and 0.39 s. `0033_explore_recurrence_one_pass` replaces the
bodies of the two recurrence functions of `explore.event` in place with
one-pass bodies computing the same values: 19 ms on 7,686 rows, no row
rewritten; a write parses each `recurrent_dates` entry once per column
(5.7 µs per entry where the shipped bodies took 21 µs).

The object pass also builds `deployments_active_entity_timestamp_idx` on
`content.deployments` (the snapshot generator's inactive-entities count) in the
migrate transaction, not concurrently, so writes to that table wait for the
build: 7.8 s on 4M narrow synthetic rows (METRICS.md, "Snapshot inactive-entities
count"), unmeasured on production. Writers are stopped for a release anyway. To
build it outside that window, run beforehand, with the same definition as
`schemas/00_content.sql`:

```sql
CREATE INDEX CONCURRENTLY deployments_active_entity_timestamp_idx
    ON content.deployments USING btree (entity_timestamp) INCLUDE (entity_id)
    WHERE deleter_deployment IS NULL;
```

The object pass creates only objects the database lacks, so it then skips the
index. A failed concurrent build leaves an invalid index of that name: drop it
before retrying.

**Migration 0024 does not support a rolling deployment from a pre-0024 binary,
even when both binaries require schema version 3.** A pre-0024 binary treats any
non-null `reward_tier` as permission to POST and ignores the new claim and lock.
It could issue a reward already claimed or quarantined by the new code. Before
running `catalyst schema migrate` for 0024:

1. Pause referral/login ingress and stop every login consumer, retry worker and
   administrative writer. Drain or stop in-flight reward work. Pending native
   login observations retain their client event IDs and may retry within their
   acceptance window. Legacy SQS messages cannot be replayed into the signed
   native endpoint: they lack the user signature, and no queue importer exists.
   Any undrained legacy messages will not advance referral progress after cutover.
2. Stop every pre-0024 binary sharing this database and disable its automatic
   restart or rollback. A fleet lease or `FLEET_JOBS_ENABLED=false` alone is not
   this gate: older login consumers do not honor the new reward lock.
3. With all writers stopped and a verified backup/restore procedure, run migrate
   and schema status using the compatible binary. Inspect imported paid receipts
   and quarantined pending claims before resuming only compatible processes.

This gate applies even when the database is already version 3; the version stamp
cannot distinguish the two reward implementations. Schema migration does not
automatically enforce the process shutdown. Do not roll an old binary back onto
the migrated database; use a reviewed forward fix or a coordinated restore and
provider reconciliation, since restoring SQL cannot undo an external reward.
No production deployment history is assumed to waive this gate.

The owned upgrade test
`populated_main_v2_referrals_survive_the_upgrade_with_minted_ids` checks a
populated shipped-main table keeps every value, gains unique ids and marks its
granted rows. A database prepared at the captured version 2 also holds
`referral_progress_ip_idx`, which the bootstrap does not define and no query uses;
schema status does not report it. From version 3 onward, the exact
immutable historical 0020 is retired: apply/migrate never execute it or invent a
receipt. Status/bootstrap verify any genuine receipt and reject the five known
retired columns, constraint and index if present. A failed release transaction
preserves the version-2 stamp, facts and constraints. Both older and newer
binaries refuse a mismatched stamp.

Retained media and independent raw notification aliases can coexist in version 3.
Reinstalling the former uniqueness or single-row layout is not a general rollback.
Quiesce and use a reviewed forward fix or restore; never delete or deduplicate
media calls or notification facts to force old constraints back. Owned upgrade
tests exercise the composed release and real migrator against captured, genuinely
prepared and shipped-main version-2 state; deployment backup, restore, historical
raw-alias loss and cutover validation remain separate operating gates.

### Retired telemetry sink

The node is not a Sentry or Segment sink: the `telemetry` schema (the sink
tables, their console state and the Shop analytics rows) left `schemas/`, no
binary reads or writes it, and client telemetry goes to Segment from the sites
and the explorer. A database stamped before the removal keeps the schema until
the release script drops it; the bootstrap and the object pass neither create
nor drop it, so the old tables are inert, not an error. Rollout, in order: set
`SEGMENT_WRITE_KEY` for the sites (`track()` sends nothing without it) and
deploy the sites build without the sink's reader (`TELEMETRY_DATABASE_URL`
leaves with it); run `catalyst schema migrate` with the binary without the
sink (steps `0032_shop_sales_index` to `0035_explore_mirror_adopted_at`; its
`serve` refuses to start before them); run that binary on every replica and
confirm no `serve` of the old build is left (its ingest writer and
`telemetry-purge` job write the schema, and the database cannot tell a quiet
one apart: ingest was off by default and both builds connect alike); then
once, with the administrative role:

```sh
psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f schemas/releases/telemetry-retired.sql
```

The release refuses a database without step `0035_explore_mirror_adopted_at`
or whose `telemetry.events` took a row in the last ten minutes (an old `serve`
still ingesting; the fleet check above is the gate for a quiet one), waits at
most 10 s for its locks, then drops the schema with its
twelve tables and nine indexes in one transaction and keeps `ops.admin_audit`:
its rows with domain `telemetry` and the CHECK value that admits them stay. The
deployment then drops the read-only role it created for the console's SQL
reader and the `TELEMETRY_*` settings. An old `serve` started after the drop
fails its bootstrap on the missing relations and stays down.
The drop is not reversible without the matching backup. Do not reset a
database.

### Retired builder scenes

The node keeps no scenes: the builder serves no project, manifest, project
file, asset pack or asset catalogue, and `schemas/50_create.sql` declares none
of their tables. A database bootstrapped before the removal keeps
`builder.projects`, `project_manifests`, `project_files`, `asset_packs`,
`assets`, `asset_contents` and `asset_catalog` until the release script
`schemas/releases/builder-scenes-retired.sql` drops them. The bootstrap and
the object pass neither create nor drop them, so until then they are inert.

What the release destroys:

- Every row of the seven tables and their three indexes
  (`projects_owner_updated_idx`, `asset_packs_project_idx`,
  `assets_pack_ordinal_idx`).
- Each `builder.uploaded_contents` row whose hash only a scene row names: a
  project file, a project, pack or asset thumbnail, or an asset file, that no
  `builder.item_contents` row and no `builder.items` hash column (`thumbnail`,
  `video`, `local_content_hash`, `content_hash`, `catalyst_content_hash`)
  names. Those hashes stop answering on `/v1/storage/contents/{hash}`.

It keeps every item, collection and publication row, and every
`uploaded_contents` row an item names or no row names. A row no row names is
an item file that was replaced or whose item was deleted, an imported row
whose item is gone, or a project blob that never entered a file set. The last
kind cannot be told apart from the others, so it stays: its uploader alone
reads it on `/v1/storage/contents/{hash}` ("Builder item files workload"),
and it keeps its blob from the collector. Blob bytes are never deleted by the release; they stay in the
store (`STORAGE_ROOT_FOLDER`) until the collector unlinks them.

Rollout, in order:

1. Deploy the binary without the scene routes on every replica and run its
   `catalyst schema migrate`, which records step
   `0080_builder_scenes_retired`. Confirm no `serve` of the old build is
   left. From this point the new binary's collector no longer counts
   `builder.asset_catalog`, so the asset-pack files the catalogue pulled into
   the store become collectable; the other scene blobs stay protected by
   their `uploaded_contents` rows.
2. Take a restore point: back up the database and the blob store, and test
   the restore. The drop is not reversible without that backup.
3. Run the release once, with the administrative role:

   ```sh
   psql "$DATABASE_URL" -X -f schemas/releases/builder-scenes-retired.sql
   ```

4. Run `catalyst storage gc` (a dry run) to see the aged blobs no domain
   names, then `catalyst storage gc --delete` to unlink them.

The release refuses, changing nothing, a database without
`meta.schema_steps`, one where step `0080_builder_scenes_retired` is not
recorded (the new binary has not migrated it), one that holds only some of
the seven tables, and one whose `builder.projects` or `builder.asset_packs`
changed in the last ten minutes (an old `serve` still editing). It runs in
one transaction and waits at most 10 s for its locks. Dropping the tables
takes an exclusive lock on `builder.uploaded_contents`, because their foreign
keys point at it, so while the release waits and runs, item file uploads and
the `/v1/storage/contents/{hash}` routes queue behind it; past 10 s it fails
and rolls back. A second run notes the tables are gone. An old `serve`
started after the drop fails its bootstrap on the missing relations; an old
build's `catalyst schema migrate` re-creates the seven tables empty, and the
release drops them again. Do not reset a database.

### Retired builder collection flags

The builder stores no published or approved flag on a collection: it derives
both on read ("Builder chain state workload" below). Step
`0082_builder_collection_flags_retired` drops the two checks that tied a
contract address to the flag (`collections_contract_published_check`,
`collections_pending_not_published_check`), so a draft can hold the contract
address computed before its deployment. A database bootstrapped before the
change keeps `builder.collections.is_published` and `is_approved` until the
release script `schemas/releases/builder-collection-flags-retired.sql` drops
them. The binary neither reads nor writes them, and the bootstrap and the
object pass neither create nor drop them, so until then they are inert
(`false` on every row the binary inserts).

What the two checks enforced, and where it holds now:

- `collections_contract_published_check` allowed a contract address only on a
  published collection. It is gone on purpose: a draft may hold the contract
  address computed before its deployment.
- `collections_pending_not_published_check` kept a published collection from
  having a publication in flight. The code holds it: the standard
  publication flow refuses a published collection when it prepares and
  when it begins, after the collection row is locked
  (`chain_state::published`), and every draft write refuses it after the same
  lock.

What the release destroys: the two columns and their values. Every other
column of every collection and item is kept.

Rollout, in order:

1. Set `CREATE_WRITES_ENABLED=false` on every replica. An old `serve` guards
   creator writes with the stored `is_published`, which this binary no longer
   sets, so beside it an old replica would accept edits to a collection the
   new binary published. This holds from the first replica that runs the new
   binary, whether or not the release has run.
2. Deploy the binary that derives collection state on every replica and run
   its `catalyst schema migrate`, which records step
   `0082_builder_collection_flags_retired`. Confirm no `serve` of the old
   build is left, then set `CREATE_WRITES_ENABLED` back.
3. Take a restore point: back up the database and test the restore. The
   drop is not reversible without that backup.
4. Run the release once, with the administrative role:

   ```sh
   psql "$DATABASE_URL" -X -f schemas/releases/builder-collection-flags-retired.sql
   ```

The release refuses, changing nothing, a database without
`meta.schema_steps`, one where step `0082_builder_collection_flags_retired` is
not recorded, one that holds only one of the two columns, and one where a
collection flagged published has no row in the Polygon collections copy, no
verified publication, no submitted linked publication and no item with an
on-chain id (the derived state would read it as a draft). It runs in one transaction and
waits at most 10 s for its lock. A second run notes the columns are gone. An
old `serve` started after the drop fails its collection reads and writes.
The standard publication's review revision is the content hash of the draft
row, so a publication prepared before the drop and reverted after it is
reviewed again. Do not reset a database.

### Retired builder item curation status

The builder stores no curation status on an item: it reads the item's
newest item curation ("Builder curations workload" below). A database
bootstrapped before keeps `builder.items.curation_status` and `is_approved`
until the release script `schemas/releases/builder-item-curation-retired.sql`
drops them. The binary neither reads nor writes them.

What the release keeps: for each third-party item the node submitted itself
(`is_published`) that has no item curation, it records one with the stored
status, the item's `local_content_hash` and the item's `updated_at`, so
the item stays published. A stored status with no curation behind it, on a
standard item or an unsubmitted one, is dropped with the column; the release
reports how many.

A node that imported builder-server before it kept item curations holds its
imported third-party items with no curation and `is_published` false: the
release drops their stored statuses, its notice counts them, and they read
as unpublished until the import's `collection_curation`, `item_curation` and
`slot_usage_cheque` steps copy their curations from builder-server. The
import writes only into a node whose builder rows are exactly what it left
there, and the release changes rows it recorded, so such a node takes no
further import: the import refuses it
(`tooling/migration/sources/builder-server/MAPPING.md`, "Before the first
run"). Run the release before the first import, as the rollout below does.

Rollout, in order:

1. Set `CREATE_WRITES_ENABLED=false` on every replica.
2. Deploy the binary that keeps item curations on every replica and run its
   `catalyst schema migrate`, which records step
   `0088_builder_collection_forum`. Until the release runs, a third-party
   item the node submitted itself reads as unpublished.
3. Take a restore point: back up the database and test the restore.
4. Run the release once, with the administrative role, then set
   `CREATE_WRITES_ENABLED` back:

   ```sh
   psql "$DATABASE_URL" -X -f schemas/releases/builder-item-curation-retired.sql
   ```

The release refuses, changing nothing, a database without
`meta.schema_steps`, one where step `0088_builder_collection_forum` is not
recorded, one that holds only one of the two columns, and one with a
third-party item submitted here, without an item curation, whose
`local_content_hash` is not 64 lowercase hex digits. It runs in one
transaction and waits at most 10 s for its locks.

That last refusal means the node recorded a submission whose content hash is
not the keccak-256 digest an item curation holds: the Foundation answered the
linked publication with another value. The release names how many such
items there are and changes nothing. List them with:

```sql
SELECT i.id, i.collection_id, i.local_content_hash
FROM builder.items i JOIN builder.collections c ON c.id = i.collection_id
WHERE c.third_party_id IS NOT NULL AND i.is_published
  AND NOT EXISTS (SELECT 1 FROM builder.item_curations k WHERE k.item_id = i.id)
  AND (i.local_content_hash IS NULL OR i.local_content_hash !~ '^[0-9a-f]{64}$');
```

Then import those items' curations from builder-server (the `item_curation`
step), which records the hash builder-server holds; an item with a curation
needs none from the release. Run the release again. Don't edit
`local_content_hash` to make the check pass: it is the hash the clients
compare with the catalyst. A second run notes the
columns are gone. Do not reset a database.

Peer sync is not a backup of local state: a node taking local writes holds the only copy of that data. Before turning a write switch on, the operator backs up the database, the blob store (`STORAGE_ROOT_FOLDER`) and the credentials (`ENCRYPTION_KEY` among them) and tests a restore; the application does not enforce this. Development and commit builds sharing a database must agree on its schema; do not reset or silently migrate shared state to fit a working tree.


### Retired builder linked publications

A third-party collection is submitted through `POST
/v1/collections/{id}/publish` alone, so `builder.linked_collection_publications`
has no reader or writer. Fresh databases don't have it. Step
`0090_builder_linked_publications_retired` clears `publication_pending` on
every third-party collection, which only that flow set, so an attempt left
in flight doesn't keep its collection's drafts at 423.

With the new binary serving and a verified backup, run
`schemas/releases/builder-linked-publications-retired.sql` after
`builder-collection-flags-retired.sql` and `builder-linked-forum-retired.sql`.
It copies the cheque of each `submitted` row into `builder.slot_usage_cheques`
(lowercased, `v` stored as 27 or 28, `created_at` the row's `updated_at`, a
salt its provider already used skipped and counted in a notice), clears
`publication_pending` on third-party collections again and drops the table,
in one transaction with a 10 s lock timeout. It refuses, changing nothing, a
database without step 0090, one that still holds the linked forum column or
the builder collection flags (whose release reads this table), and one with a
submitted row whose cheque a cheque row can't keep, a missing field included.
A second run notes the table is gone. Until it runs,
`approvalData` answers 409 for a collection whose only cheque is in that
table.

## Builder chain state workload

The builder derives a collection's chain state on read and never stores it
as a flag (`services/catalyst/builder/src/chain_state.rs`, decided in
[the builder chain state ADR](docs/adr/2026-11-19-builder-derives-collection-chain-state.md)).
It reads the shop's Polygon catalogue by shared SQL and never writes it:
`shop.collections` (`network`, `contract_address`, `name`, `is_approved`,
`creator`, `owner`, `managers`, `minters`, `created_at`, `updated_at`,
`reviewed_at`, `mirrored_at`) and `shop.items` (`network`,
`contract_address`, `item_id`, `urn`, `item_type`, `price`, `beneficiary`,
`rarity`, `total_supply`, `content_hash`, by network, contract and item id: a
minted item's body; by network and contract: what a changes submission
compares each item's content with, "Builder validation requests workload").
The builder reads `network = 'matic'` only, as upstream reads only the
Polygon subgraph. The catalogue stores Amoy's rows under `matic` too, so the
predicate holds on the builder's chain either way (`ETH_NETWORK`,
`services/catalyst/docs/builder.md` "Network").

One source writes those rows at a time, and which one it is comes from the
shared readiness rule every reader of the catalogue follows
(`chain_index::catalogue`, "Collections index" below): the collections
index once the operator hands it `matic`
(`shop.collection_projection.owned_at`), else the shop's `collections-mirror`
job. The builder selects that rule's state columns in the same statement
that reads its mirror pass, so one snapshot decides both:
`shop.collection_projection` (`network`, `owned_at`, `projected_through`,
`pending`, `generation`), `shop.chain_cursor` (`indexer`, `network`,
`last_block`, `chain_id`, `quarantined_at`, `diverged_at`, `full_history`,
`folded_block`, `folded_at` of the `collections` cursor),
`shop.collection_event` (`network`, `block_number`), `shop.collections` and
`shop.items` (`network`, for the rule's "the catalogue holds rows here") and
`shop.mirror_state` (`last_complete_pass_at` and `chain_id` of the
`collections` and `items` mirrors on `matic`, with `pass_started_at` and
`cursor_id` of the `collections` one). It asks the rule for its own Polygon
chain (`builder::network`: 137 on mainnet, Amoy's 80002 on sepolia), so an
index bound to another chain answers nothing here; the mirror binds no chain
id, so a mirror-served copy of another chain is still one the builder can't
refuse.

The builder's own rows: a `builder.collections` row is a creator's draft.

- `eth_address` is its owner: the signed-fetch signer at creation, which
  every write checks again.
- A standard collection is published through
  `builder.collection_publications`, whose verified finish writes its
  contract address and collections-v2 urn, or it arrives with the contract
  address computed before its deployment. A deployment the client sent
  itself is recorded by `POST /v1/collections/{id}/publish`: once the copy,
  or else the Polygon RPC, holds the contract at that address, each item
  gets the on-chain id of its place in creation order, and the collection
  reads as published from then on.
- A third-party collection carries its provider urn from the draft on
  (`third_party_id` is the urn without its last segment). It is published
  once an item of it has an item curation: `POST
  /v1/collections/{id}/publish` submits the items a provider manager names,
  with its slot cheque ("Builder curations workload").
- `publication_pending` freezes the draft and its items while the standard
  publication row is in flight.

The curation console's under-review listing reads the collections subgraph
through the marketplace's subgraph readers and adds no table; its committee
list reads the collections subgraph ("Curation committee" below). The
collection body and the collection listings read the catalogue
("Builder collection listings workload" below), and so do the item bodies and
listings ("Builder items workload" below).

Deployment: the node that serves the builder needs one of the two sources on
its database. Either the collections index owns `matic`
(`MARKETPLACE_COLLECTIONS_INDEX_OWNS`), which is mainnet's posture and the
reason `MARKETPLACE_MIRRORS_ENABLED` defaults off there, or the collections
mirror runs (`MARKETPLACE_MIRRORS_ENABLED=true` with
`MATIC_COLLECTIONS_SUBGRAPH_URL`; `MARKETPLACE_MIRROR_INTERVAL_SECS` sets its
period), on this node or on one sharing its database. While the serving
source cannot answer, every builder route that reads published or approved
state answers 503: the collection read, the draft listings and searches,
every draft write and the publication preparations. Nodes under the `island`
and `journey` postures, and the `offline` development profile, have neither
source, so those routes answer 503 there. The builder logs the condition once
each time it changes, naming the source that serves the catalogue and, for
the index, the reason it gives.

Invariants:

- Readiness first. Every request that reads derived state reads the serving
  source's readiness in the same connection, for its own purpose: what a page
  shows for a read, what a write is allowed by for a decision (the catalogue
  rule's `Describe` and `Authorize`). A source that cannot describe the
  catalogue at all: 503 in the builder's envelope, with the write gate's kind
  of message and nothing more. Under the mirror that is "no complete pass";
  under the index it is any refusal of the shared rule (no cursor, bound to
  another chain, quarantined, diverged, no published fold, a catalogue behind
  that fold, or collections still awaiting their creation read).
- A decision needs more than a read. Under the mirror: a last complete pass
  older than 30 minutes (`chain_state::STALE_AFTER`, twice the collections
  mirror's default period) still serves listings and bodies, but every
  decision that grants access or allows a write answers 503, and so does the
  standard publication's preparation, which refuses a published collection.
  Under the index: the same ages, because `STALE_AFTER` is the rule's
  `READY_WINDOW`; a publication older than that still describes but decides
  nothing, and a decision also refuses while the walk has read catalogue
  events past the fold it published.
- A decision also dates what it read, by the source that served it. Under the
  mirror a row is as old as its own `mirrored_at` (every pass rewrites every
  row it walks), and an absence is dated by the start of the pass that saw
  it: the start of the last complete pass, or of the pass in progress once
  its cursor is past the contract. The cursor comparison is a string
  comparison of lowercase `0x` contract addresses of one length, the order
  the subgraph walks them in (`orderBy: id`). An absence older than 30
  minutes, or one whose pass start was overwritten by the next pass, answers
  503. Under the index both date from the published fold (`folded_at`): a
  fold stamps `mirrored_at` only on the rows it changes, so a row untouched
  for months is as fresh as the publication that stands behind it, and a
  contract the published catalogue lacks is absent as of that fold. A guard
  reads no catalogue row for a collection without a contract address.
- Clocks: the mirror stamps `last_complete_pass_at`, `pass_started_at` and
  `mirrored_at` with its own host's clock, and the builder measures their age
  with its own host's clock. The hosts that run the mirror and the builder
  keep synchronized clocks: a mirror clock ahead of the builder's by some
  amount lets a decision accept data that much older than 30 minutes, and
  one behind refuses data that much younger. `folded_at` is the database's
  clock, and the shared rule allows it the `MAX_CLOCK_SKEW` ahead of the
  caller's that every other reader of the catalogue allows it.
- Published is any of: a `shop.collections` row for `('matic',
  lower(builder.collections.contract_address))`; a `published`
  `builder.collection_publications` row; an item of the collection
  with a `blockchain_item_id`; an item of the collection with an item
  curation (`builder.item_curations`). The node's own records close the window
  between a deployment and the catalogue's next write. `publication_pending` stays
  a stored state of the node's flow, not a published flag.
- `builder.collections.contract_address` is stored lowercase
  (`collections_contract_address_lowercase_check`; step
  `0095_builder_collection_contract_lowercase` sets it on an applied
  database), so its unique key holds for the lowercased address every read
  joins on.
- Approved is the catalogue's `is_approved` for a standard collection. A
  third-party collection, which has no contract, is never approved.
- A published collection begins no publication and takes no draft write.
  The standard publication refuses it when it prepares and when it begins
  (`chain_state::published`, after the collection row is locked); every draft
  write refuses it after the same lock. A collection may hold its contract
  address before deployment.
- Addresses: the catalogue stores contract, creator and owner lowercase and the
  role lists as the subgraph sends them; the builder compares
  `lower(contract_address)` and lowercases the role lists it returns.
- A write guard takes the collection row `FOR UPDATE` first and reads the
  derived state in a later statement, so a writer that waited on a
  publication sees what it committed.

Queries and indexes, measured with `EXPLAIN (ANALYZE, BUFFERS)` on PostgreSQL
18 with its default JIT, over 52,042 copy rows, 90,000 copy items, 51,745
builder collections (every standard one on the copy) and 89,000 builder
items:

| Query | Plan | Time |
| --- | --- | --- |
| Readiness, by `(mirror, network)` | a scan of the one-row `mirror_state` | 0.01 ms |
| A collection's facts by contract | `shop.collections` primary key | 0.01 ms |
| One collection's derived state (every write guard, `GET /v1/collections/{id}`) | `builder.collections` primary key, the copy joined by its primary key, `items_collection_created_idx` | 0.03 to 0.04 ms |
| An owner's drafts | `collections_owner_idx`, then per row as above | 0.1 ms |
| The public search, `LIMIT 1000` | a scan of `builder.collections` filtered by name, the copy hash-joined once | 25 ms (1,111 matches), 53 ms (every row), 13 ms (none) |
| The committee's drafts, `LIMIT 1000` | the same join; the node's own records probed per row, which costs the plan past the JIT threshold | 272 ms, 191 ms of it JIT |
| The committee's item drafts, `LIMIT 1000` | an anti join of `builder.items` to `collections_pkey`, a copy probe per item | 547 ms when every item's collection is published |

No index on the copy is added: every probe is a primary-key lookup. The two
committee listings read every row's derived state; they are signed and
committee-only.

Freshness: a collection deployed outside the node's own flow reads as a
draft until the next collections pass, up to three times
`MARKETPLACE_MIRROR_INTERVAL_SECS` (15 minutes at the default 300) plus the
subgraph's lag; with the mirror failing, its backoff decides, up to an hour,
and decisions answer 503 once the pass, the row or the absence is 30 minutes
old. `shop.items.content_hash` (the subgraph `Item.contentHash`, written by
the items mirror) follows the items pass, once per interval; a row the
mirror hasn't walked since the column was added holds NULL.

## Builder collection listings workload

The builder answers a collection's body and its two listings from
`builder.collections`, `builder.items` and the chain copy
(`services/catalyst/builder/src/collections/`).

- `GET /v1/collections`, the committee's listing: signed, current committee
  members only; the curation page asks 12 rows at a time, sorted by
  relevance, published only. At most 1,000 rows per response.
- `GET /v1/collections?q=..&is_published=true`, the public search: anyone,
  within its source address's read budget (`builder::limits`); the
  marketplace sends `status=approved&limit=5` per keystroke. At most 1,000
  rows.
- `GET /v1/{address}/collections`: signed by that address; pages of 20, or
  the address's unpublished collections unpaginated. At most 5,000 rows (the
  largest owner holds 1,542 collections).
- `GET` and `PUT /v1/collections/{id}`: one collection; a save locks its
  row, takes an advisory lock on the name (standard) or URN (third party) it
  claims, and checks that no other collection has it. A third-party save
  that changes the collection's URN moves its items' URNs to the new prefix
  in the same transaction, and first refuses (409) when an item would take a
  URN that `content.active_pointers` names with an active
  `content.deployments` entity (`deleter_deployment IS NULL`), one pointer
  probe per item of the collection. A save that creates a collection also
  counts its owner's drafts ("Drafts held per wallet" below).

Invariants:

- Values reach a listing statement only as bound parameters; every
  fragment, filter and sort is a constant chosen by matching.
- A listing reads in one read-only repeatable-read transaction with JIT off:
  the page, its total and its status counts agree, and the plans stay a few
  milliseconds of work that JIT never paid back.
- A page selects its ids first (narrow sort, `LIMIT`, `OFFSET`) and builds
  bodies only for them (`c.id = ANY(ARRAY(...))`).
- The public search resolves the published collections whose name matches
  first, probing only the published ids (`items_minted_collection_idx` and
  the third-party collections with a curated item, then `collections_pkey`
  with the name
  filter), and binds them; no statement reachable without a signature reads
  every collection.
- An address listing resolves the address's collection ids first (its
  stored rows by `collections_owner_idx`, and the copy's rows naming it
  creator, manager or minter), then binds them.
- Names are unique among standard collections case-insensitively by the
  save's check under its advisory lock (keyed by PostgreSQL's `lower()`),
  not by an index: imported data holds 64 groups of duplicate names.
- A linked contract belongs to one collection per provider:
  `collections_linked_contract_key UNIQUE (third_party_id,
  linked_contract_address, linked_contract_network)`, NULLs distinct, the
  address stored lowercase. Once set, it is never cleared: the `BEFORE
  UPDATE` trigger `collections_linked_contract_kept` refuses a row that
  sets either column from a value to NULL. The reference data holds no
  duplicate.
- The public search's item tags are at most 5 values of at most 64
  characters, each matched by a per-collection probe of the items
  (`OFFSET 0` keeps it a probe), so it never scans every item.
- Freshness: every save decides from a copy at most 30 minutes old; a read
  of a draft too, except the stored owner's read of a third-party draft or
  of a standard draft whose contract the copy doesn't hold, which a
  complete pass of any age serves, as the owner's listing does.

Indexes created with step `0083_builder_collection_listings` (the step adds the
columns, checks and the unique constraint; the object pass that follows it
builds the indexes, the function and the trigger):

| Index | Serves | Cost on write |
| --- | --- | --- |
| `items_minted_collection_idx (collection_id) WHERE blockchain_item_id IS NOT NULL` | the published filter and the public search's driving set | one entry per minted item, written when a publication assigns on-chain ids |
| `collections_standard_name_idx (lower(name)) WHERE third_party_id IS NULL` | the name-in-use check of every standard save | one entry per standard collection save that changes the name |
| `collections_third_party_urn_idx (urn_suffix) WHERE third_party_id IS NOT NULL` | the URN-in-use check of every third-party save | one entry per third-party collection |

Measured with `EXPLAIN (ANALYZE, BUFFERS)` on PostgreSQL 18 over 51,742
collections and 89,043 items copied from a production-shaped database and
52,000 copy rows (5,575 of them the builder's published contracts):

| Query | Time |
| --- | --- |
| The committee's drafts listing it replaced, 1,000 rows | 172 ms |
| Curation page: 12 rows, relevance, published only, and its count | 23 ms + 4 ms |
| Committee, 1,000 rows unsorted | 11 ms |
| Committee page of 12 by creation or update date / by name / by last activity | 6 ms / 47 ms / 176 ms |
| Committee `status=to_review` count; item tag count | 32 ms; 93 ms |
| Public search, the matching published ids then the page: 1 character (1,000 rows) / 3 characters / no match / 256 characters | 18 / 9.5 / 7.5 / 13 ms |
| Public search as the marketplace sends it (5 approved rows) | 7.8 ms |
| Public search, 1 character, 5 tags of 64 characters (the worst the bounds allow) | 13 ms |
| Address ids, owner of 1,542 / a manager-only wallet | 16 / 22 ms (the copy's role lists are scanned; a signed request about the signer's own wallet) |
| Address listing, owner of 1,542, page of 20 + total + status counts | 7 + 13 + 60 ms |
| Address listing, owner of 1,542, unpaginated | 30 ms |
| One collection's body | 0.22 ms |
| Save: row lock, advisory lock, name in use, URN in use | 0.11, 0.01, 0.17, 0.10 ms |

No index on the copy is added: a GIN index on its role lists would cost a
write on every mirror pass for 16 to 22 ms on a signed request.

An address listing's `status` filter and status counts, and the committee
listing's REQUESTED_AT and MOST_RELEVANT sorts, read each collection's newest
curation as well: a status is a rejection first, then the chain's approval
(under review while the newest curation is pending), then an approval the
chain doesn't show (disabled); REQUESTED_AT is the newest pending item
curation, else the newest item curation, else the newest collection
curation, else the creation; MOST_RELEVANT ranks to review, under review,
approved, rejected, then the rest. Each is a per-row probe of
`collection_curations_collection_created_key`, and REQUESTED_AT also of
`items_collection_created_idx` and `item_curations_item_created_key`.
Measured on a scratch copy of the fresh schema at the reference scale
(51,742 collections, 89,043 items, 38,211 item curations, 4,755 collection
curations, 52,000 copy rows), JIT off: curation page of 12 by relevance,
published only, 44 ms and its count 2 ms; a page of 12 by REQUESTED_AT_DESC
over every collection 178 ms, published only 48 ms; by relevance over every
collection 133 ms; the status counts of the owner of 1,542 collections
27 ms and its `status=rejected` page 26 ms. The sort over every collection
probes each row once; no index serves the ordering.

The committee listing's `status` and `assignee` filters read each
collection's newest curation (`collection_curations_collection_created_key`),
its pending item curations and, for `auto_reviewing` while the review flow is
on, its open validation request (`validation_requests_open_key`) and the
timeline events since that request started
(`collection_events_collection_created_idx`). A collection is in an automated
review while its newest curation is pending and it has an open request no
curator decided after; the flow's switch is read only for a listing that
filters by status or sorts by relevance. Measured on a scratch copy of the fresh schema with 8,298
collections, 4,149 on chain, two curations each and 794 open requests (count;
a page of 12 by creation, JIT off): `to_review` 18 ms, `pending` 15 ms,
`under_review` 6 ms, `auto_reviewing` 6 ms. The cost grows with the
collections the other filters leave. At the reference scale (51,745
collections, 38,211 item curations and 4,755 collection curations imported, 5,575
collections in the copy, JIT off) a committee page reads every collection in a
sequential scan: 110 to 475 ms without filters, 160 ms to 1.4 s by last
activity, 33 to 850 ms per status, 1.1 to 2.9 s with five tags, and 3 to
545 ms for its count. No index is added: the page takes the newest curation
of every collection and sorts on values derived per row, so no index reaches
the rows a page answers without changing its answers; the listing is signed
and committee-only.

## Builder items workload

The builder answers items as builder-server does
(`services/catalyst/builder/src/items/`): one item by id, a collection's
items, an address's items, every item for the committee, the save, the
delete and the file upload.

Tables and what they hold:

- `builder.items`: one row per item. `data` and `metrics` are `json`
  documents kept as the save wrote them, keys in order, because a published
  item's content hash (`local_content_hash`) serializes them in that order.
  `mappings` is `jsonb`. `urn_suffix` holds a third-party item's full URN and
  the URN the node recorded when it published a standard item.
  `is_published` is the node's record of its own publication; a
  third-party item is published once it has an item curation.
- `builder.item_contents`: one row per file an item names, with its
  `position` in the item's `contents` (array-index names first, then the
  order saved). An item may name any content hash; nothing references
  `builder.uploaded_contents` by key.
- `builder.uploaded_contents`: one row per hash and uploader, the record that
  this wallet sent the bytes and the node stored them in the blob store's
  item-files tree (`<STORAGE_ROOT_FOLDER>/item-files`), which no content or worlds
  route reads.
  An upload stores only a hash its item names, verified against the bytes.
  `size` is at most 250,000,000 bytes, the largest item video
  (`uploaded_contents_size_check`; step `0091_builder_uploaded_video_size`
  sets it on an applied database). `video` is true only on a record the
  videos route wrote after its MP4 check (step
  `0097_builder_uploaded_video_checked` adds it, false, to an applied
  database); both publications and the approval's video pin take no other
  record for a `video.mp4` entry.

Workload, at about 116,000 items, 51,700 collections and 420,000 content rows
(the reference data; measured on a scratch copy):

| Statement | Index | Measured |
| --- | --- | --- |
| a collection's items, ids then bodies (largest collection 12,665 items) | `items_collection_created_idx` | ids 3 ms; a page of 50 under 1 ms; all 12,665 bodies about 110 to 160 ms |
| an address's items: its items with no collection, the items of the standard collections it owns (stored owner while the copy lacks the collection, the copy's `creator` once it holds it) and of its providers' collections | `items_owner_updated_idx`, `collections_owner_idx`, the copy's primary key and `collections_creator_idx`, `items_collection_created_idx` | 28 ms for a page of 60 with its total, for the owner of 1,542 collections at the reference scale (a hash join over the copy's 52,000 rows) |
| `GET /v1/items`, the 1,000 oldest | `items_created_idx`, then primary keys | ids under 1 ms; their 1,000 bodies about 10 ms |
| a listing's document bytes, before its bodies (data, metrics, mappings and each file name and hash of the page's items) | primary key, `item_contents_pkey` | read with the bodies' transaction; a listing over 64 MiB is refused before its bodies |
| an item save by URN, before its access decision: the item at the path's full URN in one of the provider's collections | `items_urn_idx` (partial, `urn_suffix IS NOT NULL`), then `collections_pkey` | 0.28 ms on 115,000 synthetic items in 500 collections, against a 12 ms scan without the index |
| one item by id with its chain merge | primary keys | under 0.3 ms |
| a save's contents for 198 files, and the upload record cleanup | `item_contents_pkey`, `item_contents_hash_idx` | under 10 ms warm |
| the catalyst's entity at each listed item's URN (12,665 items, 1,500,000 synthetic deployments, 6,000 at the items' URNs, cold cache) | `active_pointers_pointer_ops_idx` per item, `deployments_entity_id_key` per hit | about 1.6 s for the whole collection; one item 0.5 ms |
| the third-party URN check's entity probe | `active_pointers_pointer_ops_idx`, `deployments_entity_id_key` | 0.5 ms |

Invariants:

- The catalyst is this node's content. A body reads, by shared SQL and in
  the same statement, the active (`deleter_deployment IS NULL`) wearable or
  emote deployment that `content.active_pointers` names at the item's
  lowercased URN: a third-party item's own URN, a minted item's URN on the
  chain copy. A third-party item matches only an entity whose metadata `id`
  is its URN exactly, a minted item one whose `id` equals its URN ignoring
  case; an entity the content denylist withholds is dropped after the read.
  A match answers `in_catalyst` true and, for a third-party item, approved,
  published and `catalyst_content_hash` = `metadata.merkleProof.entityHash`;
  no match answers the node's own records, never 503. The third-party save
  that claims a new URN refuses a URN with an active entity (409) and takes
  one without only when the process is its own content authority or
  `content::sync::item_coverage::item_history_coverage` answers covered for
  both item types, read before the last entity probe; otherwise 503 and
  nothing written. A third-party collection save that changes the
  collection's URN refuses (409) to move an item onto a URN with an active
  entity ("Builder collection listings workload"). A signer with no role
  reads an uncurated item of a published third-party collection by id only
  when an active entity holds its URN; when none does, the same coverage
  rule answers 503 before the refusal (403). The builder never writes
  these tables.
- Bounds. A collection's or an address's items answer at most 20,000 rows
  per response, `GET /v1/items` 1,000; an upload carries at most 256 parts,
  empty ones included, and 20 MiB in all; a video upload one part of at most
  250,000,000 bytes. Filters are bound values over fixed SQL.
- Pages first. A listing resolves the page's ids and the total, counting
  the matches when the page is past the last, then reads the bodies of that
  page only, all in one `REPEATABLE READ` read-only transaction without
  JIT.
- One transaction per write. A save, a delete and an upload lock the item's
  collections and the item (`FOR UPDATE`, collections first, as the
  publications do) and decide again inside the transaction. A video upload
  holds no connection while its body streams to a spool file; once the
  body has arrived it stores the file, and its transaction, which only
  checks that the file is still stored, starts after. A third-party
  save also takes an advisory lock on its URN's item part, so two saves never
  take the same item part in the provider's collections.
- Upload records follow the names. When a save or a delete leaves a hash no
  item names, in its contents or as its video, its upload records go in the
  same transaction. Before it writes a name or drops one, each takes an
  advisory lock per hash the item names before and after the write
  (`hashtextextended('builder content ' || hash, 0)`, in key order), so a
  delete waits for a concurrent save naming the same file and then sees its
  name. The blob
  collector keeps a blob while `builder.uploaded_contents.hash` names it; a
  name in `builder.item_contents.hash` keeps nothing, so once the last record
  goes the collector may take the bytes.
- A publication takes only uploaded files. The publication snapshot
  (`SNAPSHOT_QUERY` in `services/catalyst/builder/src/publication.rs`) marks
  an item `missing_content` when it names a hash with no upload record by the
  wallet that wrote that name (`item_contents.named_by`), or when the `video`
  the item names has no video record by the wallet that named it
  (`items.video_named_by`), and both the standard publication and the
  third-party publish refuse such an item before they write; the third-party
  publish reads both rules for itself (tests
  `a_standard_publication_takes_only_files_each_names_writer_uploaded` and
  `every_refusal_answers_before_anything_is_written`).

Upgrade: step `0084_builder_item_contents_order` adds `item_contents.position`
and drops the key from `item_contents.hash` to `uploaded_contents`. A step
can't retype a column or change a primary key, so the release
`schemas/releases/builder-item-documents-and-uploaders.sql` turns `data` and
`metrics` into `json` and keys `uploaded_contents` by hash and uploader. It
refuses a database without step 0084, one where a table still references
`builder.uploaded_contents` by key (run `builder-scenes-retired.sql` first)
and one where only one of the two documents is `json`; a second run notes
it's done. Until it runs, item saves and uploads answer 503 naming the
release and the item import refuses to load; item reads, listings and
deletes keep working. A node asks the database once per write until the
release holds and then stops asking.

Steps `0085_builder_item_contents_named_by` and
`0086_builder_item_video_named_by` give each stored name and kept video the
wallet that wrote it. They run before the release, while
`uploaded_contents` keeps one uploader per hash: the item's owner when it
holds that upload, else the first of the collection's provider, its chain
creator and its managers that does, else the uploader the node holds (the
upload an earlier binary published the file from), else the owner.
Measured on a synthetic copy at the reference scale (116,000 items, 51,700
collections, 422,000 content rows, 400,500 upload records, 52,000 copy rows,
2,000 items with a video), PostgreSQL 17 with default durability settings
and 128 MB of shared buffers, three runs: step 0085 takes 15.6 to 16.0 s,
step 0086 0.6 s. `catalyst schema migrate` applies its steps in one
transaction, so `builder.item_contents` stays under ACCESS EXCLUSIVE for
about 16 seconds and `builder.items` for under one, until the migrate
commits. Reads of item contents wait that long once; the rollout keeps
creator writes closed through it.

Rollout, in order:

1. Deploy the binary on every replica with creator writes closed
   (`CREATE_WRITES_ENABLED=false`) and run its `catalyst schema migrate`,
   which records step 0084. Confirm no `serve` of an older build is left.
   Once the release has run, an older binary answers 500 to every item file
   upload (its upload record names a key the release replaces) and to a
   collection listing filtered by tag, and its item saves store documents in
   `jsonb` key order, which the content hashes don't match.
2. Run `builder-scenes-retired.sql` if it hasn't run ("Retired builder
   scenes" above), then this release once, with the administrative role:

   ```sh
   psql "$DATABASE_URL" -X -f schemas/releases/builder-item-documents-and-uploaders.sql
   ```

3. If the node takes upstream's items, run the `builder-server` import while
   creator writes are still closed, and check its log for the rows it left
   out (`tooling/migration/sources/builder-server/MAPPING.md`). Run it as
   often as you need while writes stay closed (rehearsals): each run
   refreshes the node from upstream. A run doesn't carry upstream deletions
   or URN swaps, so make the final sync a start-over followed by a run:

   ```sh
   psql "$DATABASE_URL" -X -f tooling/migration/sources/builder-server/start_over.sql
   ```

   In one transaction it refuses a node that took builder writes, then
   empties the builder tables the import loads (with
   `collection_publications` and `validation_requests`), the import's ledger
   `dcl_migration.builder_imported` and its `builder-server` checkpoints;
   the run that follows imports upstream as it is then (MAPPING.md, "Start
   over"). Don't run the storage GC between the two. It needs
   `builder-linked-publications-retired.sql` to have run. A node whose builder
   rows came from an import that kept no ledger, with creator writes never
   opened, starts over with `-v unrecorded_import=on` (MAPPING.md, "Start
   over").
4. Open creator writes (`CREATE_WRITES_ENABLED=true`).

Once creator writes are open, upstream is frozen for the node: the import
writes only into a node whose builder rows are exactly what it left there,
so it refuses, before writing, a node that took builder writes, and edits
made upstream after that are not carried over.

The retype holds an exclusive lock on `builder.items` and
`builder.uploaded_contents` while it rewrites them, about ten seconds at the
reference data's size without secondary indexes and longer with them.

## Builder item files workload

The builder serves item files from the blob store's item-files tree
(`<STORAGE_ROOT_FOLDER>/item-files`) at `GET` and `HEAD
/v1/storage/contents/{hash}` and answers `GET .../exists`
(`services/catalyst/builder/src/handlers/storage.rs`). One statement,
`FILE_READ` in `services/catalyst/builder/src/access.rs`, decides each
request before any byte is read.

Each `builder.item_contents` row keeps `named_by`, the wallet whose save wrote
that name (`items/save.rs`: a re-sent file and hash, or a hash the item
already named under another file name, keeps its writer; a hash the item
didn't name takes the saving signer; the import writes the item's owner). An
item's `video` is a name too, with its writer in `builder.items.video_named_by`
(kept while the video is, else the writer of the item's own entry for that
hash, else the saving signer; the import writes the owner). A name counts only
while `builder.uploaded_contents` holds `(hash, named_by)`, or
`(video, video_named_by)` for a video.

It reads, never writes:

- `builder.uploaded_contents` by `hash`: the wallets that sent the bytes, in
  upload order for the public answer, and `(hash, signer)` for a signed one.
- `builder.item_contents` by `(hash, named_by)` and `builder.items` by
  `(video, video_named_by)` (`items_video_idx`) for each of those wallets,
  then `builder.items` and `builder.collections` by primary key: whether a
  name that counts sits in a published item (a third-party item with an item
  curation, `item_curations_item_created_key`), or, for an entry, in an item the signer owns or whose
  third-party collection it manages.
- The chain copy row of each standard collection (`shop.collections` by
  network and contract, any age) and the node's own publication records, for
  whether the collection is published.

Workload, at the reference size (51,744 collections, 116,181 items, 417,340
content rows, 302,093 upload records, 5,575 chain rows; scratch copy, custom
and generic plans):

| Request | Measured |
| --- | --- |
| an unsigned read of a published item's file (the hot path) | 0.25 to 0.3 ms |
| the same, with a wallet that holds the bytes naming them in 100,000 drafts | 0.22 to 0.26 ms |
| a signed read of that file, by a stranger or by that wallet | about 0.3 ms |
| a draft's file named in 100,000 drafts of a wallet without the bytes, unsigned or signed | 0.1 to 0.4 ms |
| an unsigned read of the hash most items name (2,421) | 2.4 to 2.6 ms |
| a stranger's signed read of that hash | 2.5 to 13 ms |
| the largest owner's (12,669 items) signed read of that hash | 9.9 to 13.3 ms |
| an absent hash | under 0.2 ms |
| worst case: a hash no published item names, its bytes held by a wallet that names it in 100,000 of its own drafts | about 100 ms |

Every probe is index-served (`uploaded_contents_pkey`,
`item_contents_hash_named_by_idx`, primary keys,
`items_minted_collection_idx`). A request's cost grows only with the names
written by wallets that hold the hash's bytes: names written without the
bytes are never visited, the public answer stops at the earliest uploader's
published name, and a signed request runs its own branches only when the
public answer is no. So a published file's reads, signed or not, stay bounded
however many drafts name it. The worst case needs a hash no published name
reaches first, and a wallet that uploaded its bytes itself and names it in
many drafts: for a private file that wallet already holds the bytes, and the
cost grows linearly with its own names (about 100 ms at 100,000). Per-signer
limits on saves bound it.

Invariants:

- The answer depends on the hash and the verified signer only. A hash that
  isn't a canonical CID never reaches SQL or the store.
- A stale copy never grants. The copy never deletes a collection row, so a
  row of any age proves a collection on chain; the decision takes no
  `DecisionView` and no committee read, and a stale copy only leaves a
  collection the node holds no record of unpublished a while longer.
- An upload record is the only proof a wallet holds a file, and a name in an
  item opens a file only when its writer holds one. On-chain roles never
  stand in for the writer.
- A save or a delete that leaves no item naming a hash removes its upload
  records in the same transaction, so the file is refused at once. A record
  that no item names (an imported record whose item is gone, a blob of a
  retired scene project) stays readable by its uploader alone and keeps its
  blob from the collector.

Upgrade: step `0086_builder_item_video_named_by` adds `video_named_by`
(nullable, a check that refuses an empty or uppercase writer) and fills each
video from the writer of the item's own entry for that hash, one holding an
upload record first; a video no entry of its item names keeps no writer, so it
opens nothing until a save writes it again. `schema migrate` builds
`items_video_idx` from `schemas/50_create.sql`.

Upgrade: step `0085_builder_item_contents_named_by` adds `named_by` (`NOT
NULL DEFAULT ''`, a check that refuses an empty or uppercase writer) and fills
it in place. Each existing name goes to the first wallet that could have
written it and holds the bytes, else to the item's owner: in order, the
item's owner, the stored owner of a third-party collection, a standard
collection's chain creator (else its stored owner), a chain manager, each
only when it holds an upload record for the name's hash. The index
`item_contents_hash_named_by_idx` is created by `schema migrate` from
`schemas/50_create.sql`.

### Storage held per wallet and per node

A wallet's uploads may hold a bound of bytes and files that no published
item names, and every wallet's together `BUILDER_UNPUBLISHED_MAX_BYTES` and
`BUILDER_UNPUBLISHED_MAX_FILES` (`builder::limits::within_storage`; the
values are in `services/catalyst/docs/builder.md`, "Bounds"). `POST
/v1/items/{id}/files` and `POST /v1/items/{id}/videos` ask once each, after
the access decision and the upload's place and before the body is read; the
body's declared length, else the route's largest body, counts as stored.

Each upload reads two things:

- The wallet's whole total and count, from
  `uploaded_contents_uploaded_by_idx (uploaded_by) INCLUDE (size)` alone (an
  index-only scan): 0.1 ms for a wallet of 72 records, 2.7 ms for one of
  36,000. Most uploads stop here for the wallet.
- The node's last count of unpublished uploads, kept in process memory for a
  minute, plus what this process stored since that count ran.

The count runs one at a time per process, in a task of its own once the kept
count is a minute old. A request waits for a count only when none is kept
yet (the process's first upload) or when its wallet's whole total passes the
wallet's bound and no count younger than a minute lists the wallet; no other
request scans the table. The count has two stages:

1. One aggregate over `builder.uploaded_contents`, grouped by uploader
   (`GROUPING SETS ((uploaded_by), ())`): the total of every record, and the
   totals of each wallet whose records come within one largest upload of its
   bound (a video's body in bytes, an upload's parts in files). A scan of the
   table.
2. Only when a wallet is listed or every record together reaches half the
   node's bound: the records that no published item names, per listed wallet
   and for the node, as one anti-join of the records against the set of
   hashes a published item names in a name whose writer holds an upload
   record (`PUBLIC_HASHES` in `builder/src/access.rs`, the item files rule's
   public answer as a set, materialized once), under a 50-second statement
   timeout with JIT off. A count that can't finish in time logs a warning and
   counts every record, which bounds the unpublished ones from above.

Between counts, a listed wallet's count moves by how much its whole total
changed since, and the node's by what this process stored, so a publication
frees a wallet's uploads within a minute.

Measured on PostgreSQL 18 with a release build over a synthetic table: both
stages at 1,000,000 upload records and 1,000,000 item names took 2.8 to 3.1 s
with 100 wallets holding each hash and 3.3 s with one holder each. The cost
is linear in the records and the names and independent of how many wallets
share a hash; near 10,000,000 records it approaches the statement timeout.

Invariants:

- A published item's files never count, so publishing frees a wallet's
  bound; deleting an item frees it once no item names the hash (the delete
  removes the upload records in its transaction).
- Uploads in flight at once can each pass the check: a wallet's video and
  four file uploads in flight can overshoot its bound by their sizes, and
  the node's bound counts another process's uploads only from the next
  count, at most a minute later.
- One process runs one count at a time. Once a count is kept, a request
  whose wallet's whole total is within its bound, or whose wallet a count
  younger than a minute lists, never waits for one.

`schema migrate` builds the index from `schemas/50_create.sql`.

### Drafts held per wallet

A wallet's drafts are bounded too (`builder::items::save` `within_documents`
and `builder::collections::save` `within_collections`; the values are in
`services/catalyst/docs/builder.md`, "Bounds"): the items it holds that no
publication names, its unpublished collections, and the stored bytes of
those items' documents. The busiest wallet in the reference data holds
12,669 items and 1,542 collections.

Every item save, and every save that creates a collection, first takes a
transaction-scoped advisory lock keyed by its owner (`builder drafts of
<owner>`), so the saves of one wallet sent at once count one after another.
Then, in the save's transaction:

- An item save counts every item the owner holds by `eth_address`
  (`items_owner_updated_idx`), and only when that many items at the largest
  item body could pass the byte bound, sums their stored documents
  (`pg_column_size` of `data`, `metrics` and `mappings`).
- A save that creates a collection counts every collection the owner holds
  by `eth_address` (`collections_owner_idx`).
- Only past a bound does it count the unpublished ones: the items of a
  standard collection that neither the chain copy nor the node's
  publication records show published, the items with no collection, the
  third-party items without an item curation, and the collections not
  published. The save is refused (413) only when those pass the bound.

Invariants:

- A published item or collection never counts, so publishing frees a
  wallet's bound.
- Only a new item counts toward the item bound: a wallet at its bound still
  saves the items it holds, within the byte bound.
- Two saves of one wallet never both pass a bound by counting before the
  other writes.

## Builder newsletter workload

`POST /v1/newsletter` forwards each accepted subscription to the
newsletter service and stores nothing: no statement reads or writes
`builder.newsletter_subscriptions`, which stays in the schema. Its budgets,
in process memory, bound the forwards: 10 an hour per source address, 3 a
day per email, 1,000 an hour per node.

## Builder small reads workload

The builder answers four unsigned reads from its own rows and the chain copy
(`services/catalyst/builder/src/handlers/small_reads.rs`). The Shop's item
page (`apps/ui3/src/shop/detail/builder.ts`) calls the item contents read
for a smart wearable's video on each view. No client in this repository
calls the addresses read: the Shop reads a campaign's collections from its
own `GET /shop-api/v1/campaign-collections`, and the addresses read by tag
serves builder-server's clients. Every builder read spends one token of its
source address's budget of reads (`limits::SOURCE_READS`, 3,000 a minute);
an addresses read spends `limits::ADDRESSES_TOKENS` (50) more, since it
costs 40 to 100 ms of database time at the reference size, and a request
that varies its query string misses any cache the five-minute
`Cache-Control` lets in front of it. The rarities and `GET /v1/info` read no
table.

- `GET /v1/published-collections/{address}/items/{id}/utility` and `GET
  /v1/items/{address}/{id}/contents`: one item, found by its standard
  collection's stored contract (`collections_contract_address_key`) and its
  on-chain id among that collection's minted items
  (`items_minted_collection_idx`), then read by primary key. A contract that
  isn't a lowercase address, or an id that isn't decimal digits, reads
  nothing.
- The contents read takes the item's entries in order (`item_contents_pkey`)
  and runs the item files rule's public answer (`access::PUBLIC_FILE`, the
  predicate `FILE_READ` uses) for each entry in the same statement, and
  `FILE_READ` for a smart wearable's kept video, so it answers only files an
  unsigned request may read.
- `GET /v1/addresses`: the public search's listing over published standard
  collections only. It resolves the published ids first
  (`items_minted_collection_idx`), then probes each one's items for the tags
  (`items_collection_created_idx`). Without pages it answers every
  published standard collection's contract address; a page holds at most
  1,000, with the total.

Workload, at the reference size (50,015 collections, 112,955 items, 406,229
content rows, 293,927 upload records, 52,000 chain rows of which 5,105 are
published builder collections; `EXPLAIN (ANALYZE, BUFFERS)` of the
statements the node sends):

| Request | Measured |
| --- | --- |
| an item's utility, the contract with the most minted items (70) | under 0.5 ms (1.6 ms cold) |
| an item's contents, the minted item with the most entries (173) | about 1 ms warm, 10 ms cold |
| addresses, unfiltered (1,000 rows) | published ids 5 ms, the page 6 to 10 ms |
| addresses, unfiltered without pages (5,461 published of 50,015) | 53 to 60 ms through the router, 76 ms cold |
| addresses by the most used tag (187 collections) | 40 to 60 ms |
| addresses with `q`, five 64-character tags, paginated (the worst the bounds allow) | about 75 ms with its total |

Invariants:

- No statement reachable without a signature reads every collection or every
  item: the tag probe stays within the published collections' items.
- An answer names no draft: an item is found only by an on-chain id, which
  only a published collection's items hold, and the addresses read lists only
  published collections, never a draft's precomputed contract.
- Every value from the path or the query reaches SQL as a bound parameter.

## Builder collection lifecycle workload

The builder's lifecycle routes (`services/catalyst/builder/src/collections/lifecycle.rs`,
`services/catalyst/builder/src/collections/publish_third_party.rs`,
`services/catalyst/builder/src/terms.rs`) are rare writes by a collection's
owner or managers: a lock and a terms acceptance per publication, a delete
per abandoned draft, the old builder web's publish call every five seconds
until the chain holds the collection, and a third-party publish per batch
of items a provider's manager submits for curation.

Tables and what they hold:

- `builder.collections.lock`: the owner's last lock, set by `POST
  /v1/collections/{id}/lock` with the node's clock to the millisecond. It
  holds for a day from that instant; while it holds, saves of the
  collection, item saves and creations in it, item deletes and the
  collection's delete answer 423. Uploads are never locked.
- `builder.terms_acceptances`: one row per collection, signer and event,
  with the body the warehouse receives, the email address included; an
  acceptance names at most as many hashes as its collection has items, each
  at most 64 ASCII letters and digits. A new acceptance deletes the row the
  warehouse already took and merges into the one it hasn't (its hashes, then
  the new ones it lacks, the newest kept up to the collection's item count
  and at most 40,000), so no acceptance is lost
  before it is forwarded. A delivery marks the row forwarded only while its
  body is still the one sent. Only the terms route inserts, updates and
  deletes its rows, and only its forward reads and updates them; no other
  statement reads it, no route answers it, and an operator reads it with
  SQL.
  A delete of the collection keeps the rows (no foreign key). The schema has
  no role that narrows who reads it beyond those statements.
- `builder.slot_usage_cheques`, `builder.item_curations`,
  `builder.collection_curations`: a third-party publish writes one cheque
  (its signature, salt and quantity, a salt used once per provider by
  `UNIQUE (third_party_id, salt)`), a pending curation of each named item and
  a new pending curation of the collection, all or nothing. A cheque outlives
  its collection; the curations go with their item or collection.

Statements:

| Request | Statements | Index |
| --- | --- | --- |
| lock | the collection row `FOR UPDATE`, the decision, one update | `collections_pkey` |
| delete | the collection row, then its items `FOR UPDATE ORDER BY id`; the decision; 503 when a standard collection's address differs from the one the RPC was asked about; the items' contents, the items and the row deleted; the upload records no item names any more | `collections_pkey`, `items_collection_created_idx`, `item_contents_pkey`, `item_contents_hash_idx` |
| third-party publish | the collection row, then the provider's advisory lock, then the collection's named items `FOR UPDATE ORDER BY id`; the decision; the provider's submitted items counted against its allowance; the named items and their contents read; their files checked in one batch; the cheque inserted; one insert of the item curations; one of the collection curation | `collections_pkey`, `items_pkey`, `item_contents_pkey`, `collections_linked_contract_key`, `slot_usage_cheques_third_party_salt_key` |
| publish | the collection's items in creation order, the copy's row and item ids for its contract; to assign ids, the rows locked as for a delete and one update per item | `items_collection_created_idx`, `shop.collections` and `shop.items` primary keys |
| terms | the collection's item count; one delete of the signer's forwarded row of the event; one read of its waiting row; one insert or update of it; one update when the forward succeeds | `items_collection_created_idx`, `terms_acceptances_collection_signer_event_idx`, `terms_acceptances_pkey` |
| terms forward pass | claims at most 50 due rows `FOR UPDATE SKIP LOCKED`, one update per delivered row | `terms_acceptances_due_idx` |

Invariants:

- One transaction per write, holding the collection row before its items
  (the order of the item writes and the publications), with the decision
  made again inside it.
- A Polygon RPC read (`eth_getCode` and `itemsCount()` at the finalized
  block, kept five seconds per contract, one read at a time) runs before the
  transaction and never holds a connection.
- A delete leaves no upload record that no item names, and touches no row
  of another collection.
- A third-party publish takes the collection, then the provider, then only
  that collection's items, and counts the provider's free slots under the
  provider's lock, so concurrent publishes of one provider spend each slot
  once and no publish locks another collection's item.
- The forward is at least once: at most six attempts, the wait doubling from
  a minute; a row the warehouse took is never claimed again, and one whose
  body it refused (400, 413, 422) gets no attempt left.

Upgrade: step `0087_builder_collection_lock` adds `collections.lock`; the
schema's object pass creates `builder.terms_acceptances` and its indexes.

## Builder third parties workload

The builder's third-party routes (`services/catalyst/builder/src/third_parties.rs`,
`services/catalyst/builder/src/handlers/third_parties.rs`) and every
decision about a third-party collection read the third-party registry and
`builder.virtual_third_parties` by SQL. The table holds the
providers the registry doesn't have yet: tens of rows, one per provider a
creator started before registering it, written rarely.

On Polygon the registry is the shop's published index (see "Third-party
registry"), read and never written through
`services/catalyst/chain-index/src/third_party_index.rs`, the reader the
shop's Lambda provider routes use. One statement returns the latest
version of every provider at the `third_party_registry` cursor's published
block; another returns a provider's receipts with a given cheque digest at
that block. Both answer no publication, and the builder 503, unless the
cursor row on `matic` is bound to chain 137, has `full_history`, is outside
quarantine and divergence, and published (`folded_block`, `folded_at`) within
the last 30 minutes. The builder reads `shop.chain_cursor` (`indexer`,
`network`, `chain_id`, `full_history`, `quarantined_at`, `diverged_at`,
`folded_block`, `folded_at`) and `shop.third_party_registry_event`
(`block_number`, `log_index`, `provider_id`, `state`, `receipt`). On Amoy,
which the shop doesn't index, the registry is the registry subgraph, read
over HTTP.

Tables and what they hold:

- `builder.virtual_third_parties`: a provider id (at most 512 characters),
  its managers (lowercased addresses), `raw_metadata`
  (`tp:1:<name>:<description>[:<network>-<address>;...]`) and
  `is_programmatic`. A save that creates the first collection of a
  provider neither the registry nor this table has inserts the row, with
  the signer as its only manager; a save of a collection with a linked
  contract lists that contract in the row; `PATCH /v1/thirdParties/{id}`
  sets `is_programmatic`; `DELETE /v1/thirdParties/{id}` removes the row
  once the registry approved the provider, for a manager the registry lists
  whether the row lists it or not, and while the registry has it unapproved
  only for a manager both the registry and the row list, as a change needs;
  the delete of a provider's last collection removes it. No foreign key: a row outlives its registry
  record until one of those deletes.

Statements:

| Request | Statements | Index |
| --- | --- | --- |
| a decision about a collection or item | whether it is third-party; the collection row with its provider's row (`LEFT JOIN`) | `collections_pkey`, `items_pkey`, `virtual_third_parties_pkey` |
| an address's own listings and drafts | the provider ids the wallet manages: the rows naming them or listing the wallet; then `third_party_id = ANY($ids)` | `collections_linked_contract_key` (leading `third_party_id`), `items_collection_created_idx` |
| item URN in use | the provider's items holding the item part | `collections_linked_contract_key`, `items_collection_created_idx` |
| a signed read of a private file | the providers of the third-party items naming the hash, at most 20 | `item_contents_hash_idx`, `uploaded_contents` primary key |
| `GET /v1/thirdParties/{id}/slots` | the provider's items with an item curation | `collections_linked_contract_key`, `items_collection_created_idx`, `item_curations_item_created_key` |
| a registry read on Polygon | the cursor row, then the latest version per provider at or below its published block | `chain_cursor` primary key, `third_party_registry_provider_version_idx` |
| `approvalData`'s receipt check on Polygon | the cursor row, then the provider's versions at or below its published block whose receipt holds the digest | `chain_cursor` primary key, `third_party_registry_provider_version_idx` (leading `provider_id`) |
| create, update, delete of a row | an advisory transaction lock on the provider id, the row, one write | `virtual_third_parties_pkey` |
| collection delete | the provider's lock, then the row if no collection of the provider is left | `collections_linked_contract_key` |

Invariants:

- A write locks the provider id (`pg_advisory_xact_lock`) before it reads
  the row, in the transaction that writes the collection, so two first
  collections of one provider create one row and the second save decides
  on it.
- The registry read runs before the request takes a connection and is never
  retried inside a transaction; on Polygon it borrows one pool connection
  for its statement, and one read runs at a time on the node. A write
  decides on a read that started after it began and decides again inside
  its transaction from that same read. A read-only decision also takes a
  read that started up to `kept::READ_WINDOW` (5 seconds) before it.
- On Polygon a read sees the index's publication, never a version above the
  published block, so a decision rests on the chain as of that block: at
  most 30 minutes old by the publication rule, and unavailable past it.
- The free slots a provider has are its indexed (or subgraph) item
  allowance less its items with an item curation; the index's consumed
  count isn't part of the builder's accounting.
- Measured at the reference size (51,745 collections, 34 third-party,
  116,190 items, 7 rows): every statement above under 6 ms.

Upgrade: the schema's object pass creates `builder.virtual_third_parties`
and its constraints; no step. The import's `virtual_third_party` step
copies upstream's rows (`tooling/migration/sources/builder-server/MAPPING.md`).

## Builder curations workload

The builder keeps builder-server's review records
(`services/catalyst/builder/src/curation/mod.rs`): a collection's reviews,
an item's submissions for review, a collection's review events and the slot
cheques of a third-party publication. Each row is its own state: an item's
curation status is the status of its newest item curation, read where it is
needed, and no flag on `builder.items` or `builder.collections` copies it.
A third-party item is published once it has an item curation, whatever its
status, and a collection is published once an item of it has one
(`curation::ITEM_CURATED`, `curation::COLLECTION_ITEMS_CURATED`, part of
`chain_state`'s published rule).

Sizes at the reference data (May 2025): 4,755 collection curations over 3,502
collections (at most 11 per collection), 38,211 item curations over 34,974
third-party items (at most 13 per item), 34 cheques over 23 collections, no
events. Every review adds about five events.

Tables and what they hold:

- `builder.collection_curations`: one row per review request of a
  collection: `status` (`pending`, `approved`, `rejected`), `assignee` (a
  committee member's lowercased address), `reviewed_by` (a lowercased
  address or `validator`), `rejection_reasons` (one or more of the twelve
  reasons builder-server accepts), `rejection_message` (1 to 3,000
  characters). A decision updates the newest row in place; a resubmission,
  a retry or an appeal inserts a new one. `(collection_id, created_at)` is
  unique, so the newest row is one row.
- `builder.item_curations`: one row per submission of a third-party item:
  `status`, `content_hash` (the keccak-256 digest of the reviewed item, 64
  lowercase hex digits, not a blob key) and `is_mapping_complete`.
  `(item_id, created_at)` is unique. Every insert goes through
  `curation::record_item_curation`, or `curation::record_item_curations` for
  the items of one third-party publication, which stamp the row after the
  item's newest one, so the newest row is the last written.
- `builder.collection_events`: append-only, one row per review step:
  `type` (twelve values), `actor` (`creator`, `curator`, `validator`,
  `system`), `actor_address`, `payload` (a JSON object). Read newest first
  by `(created_at, id)`. One verdict per validation: the partial unique
  index on `(collection_id, type, payload->>'validationId',
  COALESCE(payload->>'reason', ''))` over the four verdict types.
- `builder.slot_usage_cheques`: one row per signed slot cheque of a
  third-party publication: `third_party_id`, `signature` (0x and 130 hex
  digits, `v` 27 or 28), `salt` (0x and 64 hex digits, unique per
  provider), `qty` (positive). Never updated by a route. A deleted
  collection's cheques stay with `collection_id` NULL (the foreign key sets
  it), so a spent salt stays spent; step
  `0093_builder_slot_cheques_outlive_collections` drops the column's
  `NOT NULL` and recreates the key with `ON DELETE SET NULL` on a database
  that has the table.
- `builder.collections.forum_link` (an `http(s)` URL without spaces, at
  most 2,048 characters) and `forum_id` (the forum post, only with a
  link). These columns are the one source of a collection's forum link.
  The node builds a new link under `FORUM_URL`; it never fetches the stored
  link. `forum_claimed_at` is a pending topic attempt, only without a link.
  Claiming locks the collection, checks access again (and a standard
  collection's publication), and commits before the forum call. A claim
  holds for 60 seconds and an attempt ends within 45. A stored link is the
  only proof of a topic: when the forum made one whose link was not
  stored, the next attempt after the claim asks the forum again. Recording
  the link clears the claim and keeps a link already stored.

Deletes: an item's curations and a collection's curations and events go
with them (`ON DELETE CASCADE`); the node refuses to delete a third-party
collection or item once curated. A cheque keeps its collection
(`ON DELETE NO ACTION`): a delete that reaches a collection with a cheque
fails.

Statements:

| Request | Statement | Index |
| --- | --- | --- |
| a collection's newest curation, a decision, a listing row's `curation_status` and last activity | `collection_id = $1 ORDER BY created_at DESC LIMIT 1` | `collection_curations_collection_created_key` |
| the committee's listing by assignee and status | the newest curation per collection (`DISTINCT ON (collection_id) ... ORDER BY collection_id, created_at DESC`), filtered | sequential read of the table (4,755 rows) |
| `GET /v1/curations` for the committee | the newest curation per collection, at most 20,000 rows | sequential read of the table and a sort |
| `GET /v1/curations` for another wallet | the newest curation of the collections whose chain copy row names it as creator, manager or minter, and of its providers' collections | `collections_contract_address_key`, `collections_third_party_urn_idx`, then the sequential read above |
| `GET /v1/collections/:id/itemCurations` | each item of the collection joined to its curations, the newest per item, at most 20,000 rows | `items_collection_created_idx`, a hash join with the item curations |
| `GET /v1/collections/:id/items` with `synced`, a third-party `status` or `mappingStatus=unpublished_mapping` | each item of the collection with its newest curation (`LATERAL ... LIMIT 1`) | `items_collection_created_idx`, `item_curations_item_created_key`, backward |
| a curator's decision: the collection's newest `review.approved` or `review.rejected` | `collection_id = $1 AND type IN (...) ORDER BY created_at DESC, id DESC LIMIT 1` | `collection_events_collection_created_idx` |
| an item's newest curation (`curation::newest_item_curation`, the one definition: the last created), once per listed item | `item_id = $1 ORDER BY created_at DESC LIMIT 1` | `item_curations_item_created_key`, backward |
| the newest curation of each item of a collection | items by `collection_id`, each item's newest curation | `items_collection_created_idx`, `item_curations_item_created_key` |
| an item is curated: the file rule, by-id reads, saves, deletes, slots | `EXISTS (... WHERE item_id = i.id)` | `item_curations_item_created_key` |
| a collection has a curated item or a pending one | items by `collection_id` joined to their curations | `items_collection_created_idx`, `item_curations_item_created_key` |
| a third-party collection's body: its first curated item's newest curation, `is_mapping_complete` | items by `collection_id` in id order, their newest curation | `items_collection_created_idx`, `item_curations_item_created_key` |
| the public search's published collections | third-party collections with a curated item | `collections_third_party_urn_idx`, `items_collection_created_idx`, `item_curations_item_created_key` |
| a collection's events page and its newest event | `collection_id = $1 ORDER BY created_at DESC, id DESC` | `collection_events_collection_created_idx` |
| the validator sweep's started runs in a window | `type = 'review.automated_started' AND created_at` in range | `collection_events_automated_started_idx` |
| a verdict recorded once | `INSERT ... ON CONFLICT DO NOTHING` | `collection_events_verdict_validation_idx` |
| a collection's newest cheque (`approvalData`) | `collection_id = $1 ORDER BY created_at DESC LIMIT 1` | `slot_usage_cheques_collection_created_idx` |
| a third-party publish's free slots | the distinct items with a curation of the provider's collections | `collections_linked_contract_key` (leading `third_party_id`), `items_collection_created_idx`, `item_curations_item_created_key` |
| a third-party publish's named items | `id = ANY($1) ... FOR UPDATE`, at most 20,000 ids | `items_pkey` |
| a third-party publish's pending check | the collection's items joined to their curations, `status = 'pending'` | `items_collection_created_idx`, `item_curations_item_created_key` |
| a cheque whose salt the provider used | `INSERT ... ON CONFLICT (third_party_id, salt) DO NOTHING` | `slot_usage_cheques_third_party_salt_key` |
| a third-party publish's item curations | one `INSERT ... SELECT` over the named items, each stamped after its newest curation | `item_curations_item_created_key` |
| `approvalData`'s content hashes | each curated item of the collection, its newest curation | `items_collection_created_idx`, `item_curations_item_created_key` |

Measured at the reference size, events synthesized at five per review: the
newest curation of each of the 12,665 items of the largest collection in
20 ms; that collection's body in 10 ms; the bodies of a 1,000-row
collection listing page in 82 ms; the slot count of its provider in 9 ms;
the committee listing's newest curations in 3 ms; every other statement
under 1 ms. An item list reads each listed item's newest curation with one
index probe (about 6 µs a row) and never the collection's other items: the
unpaged bodies of the largest collection's 12,665 items take 742 ms, most of
it the `id = ANY(...)` lookup of the rows, and the largest owner's 12,669
items 99 ms. Only an item read by itself reads the collection's first
curated item (7 ms in the largest collection). The committee's
`GET /v1/curations` reads its rows in 1.3 ms; `GET
/v1/collections/:id/itemCurations` of the largest collection in 169 ms; that
collection's `synced=true` page in 120 ms and its pending `status` page in
8 ms.

Invariants code upholds:

- Every insert of a curation goes through `curation::record_item_curation`,
  `curation::record_item_curations` (the items of one third-party
  publication, in one statement) or
  `curation::record_collection_curation`, each taking a `CurationGrant`:
  all lock the collection row until the transaction ends and stamp the row
  1 µs after the newest of its item or collection when that is later than
  now. A writer that changes a row sets
  `updated_at` to `GREATEST(updated_at, now)`.
- A writer of events stamps `created_at` after the collection's newest
  event, under the collection lock.
- A cheque's `third_party_id` is its collection's provider.
- A third-party publish (`collections/publish_third_party.rs`) runs in one
  transaction: the collection row `FOR UPDATE`, then the provider's
  advisory lock (`builder.virtual_third_parties:<id>`, the key every write
  of the provider takes, always after a collection row), then the access
  decision again, the free slots, the named items `FOR UPDATE`, the cheque,
  the item curations (`curation::record_item_curations`) and one new
  pending collection curation. Two publishes of one provider spend its free
  slots one after the other. A cheque is stored lowercase with a 65-byte
  signature (a 64-byte compact one is expanded, `v` 0 and 1 stored as 27
  and 28); a salt the provider already used refuses the publish with 400
  and nothing is written. No registry, forum or Slack call runs while it
  holds the connection.
- A curation write (`curation::writes`) locks the collection row, decides
  again who may write, reads the newest curation and asks the transition
  table, all in one transaction; a committee write adds its
  `ops.admin_audit` row (domain `create`) in it. A collection's approval
  also sets each smart wearable's `items.video` to the `video.mp4` hash its
  contents name, in the same transaction.

Upgrade: the object pass creates the four tables; step
`0088_builder_collection_forum` adds the forum columns and their checks. The
import's `collection_curation`, `item_curation`, `collection_event` and
`slot_usage_cheque` steps copy upstream's rows
(`tooling/migration/sources/builder-server/MAPPING.md`).

Step `0089_builder_collection_forum_claim` adds the claim timestamp and copies
any linked publication's retained forum link into its collection before
writes resume. It preserves an existing collection link. With writers
stopped and a verified backup, run
`schemas/releases/builder-linked-forum-retired.sql` to remove the linked
publication's extra column; this release repeats safely and never replaces
a collection link. Fresh databases have only the collection's columns.

## Builder forum workload

Each published collection has at most one forum topic, whose body
describes at most 20 items in creation order. The publish opens it after
its transaction commits, in a background task; a manager's
`POST /v1/collections/{id}/post` asks for it again, answers a stored link
without calling the forum, and never changes a topic's post. Claims and
link writes use the collection's primary key; item descriptions use
`items_collection_created_idx`. No additional index or table is needed. A
topic the forum made whose link was never stored is found among the
forum account's newest topics and kept when its first post names the
collection. A committee reply reads only its collection's forum post id
and resolves the topic through the configured forum API. Calls hold no
database connection.

For a standard collection's creator name, builder reads, never writes,
`content.active_pointers` (`pointer`, `entity_id`) and `content.deployments`
(`entity_id`, `entity_type`, `entity_metadata`): the active profile's first
avatar supplies a nonempty claimed name; otherwise the address is shortened.
The pointer key and deployment entity index serve this bounded lookup.

## Builder validation requests workload

The builder records the wearable validator's work in
`builder.validation_requests` and refuses replayed validator calls with
`builder.validator_seen_signatures`
(`services/catalyst/builder/src/validator.rs`, `validator/claims.rs`,
`handlers/validator.rs`; decided in
[the validator ADR](docs/adr/2026-11-21-builder-validator-pulls-reviews.md)).
The object pass creates both tables. Step
`0092_builder_validation_retry` widens `validation_requests_trigger_check`
to the trigger `retry` on a database that has the table; the object pass
creates it with that check where it doesn't.

Writers and readers:

- A standard collection's first publication, a creator's changes
  submission and, with the review flow on, a creator's retry insert a
  request in their own transaction, under the collection's row lock: a count of the collection's requests that UTC day
  (`validation_requests_collection_created_idx`), the open one settled
  `superseded` (`validation_requests_open_key`), then the insert.
- A claim takes the oldest open request with claims left whose lease isn't
  held and whose collection's lock doesn't hold
  (`validation_requests_open_created_idx` joined to the collection's primary
  key, `FOR UPDATE OF r SKIP LOCKED`, `LIMIT 1`), reads its items, and writes
  its claim, lease and `content_hashes` in the call's transaction.
- A lease extension and a verdict update one request by primary key, with
  its `claim_id` in the predicate. The verdict reads that row `FOR UPDATE`
  first, `claims` and `content_hashes` among its columns: the hashes the
  claim handed over decide which items the verdict judged, and the count
  how long a retryable error holds the request back.
- The leased `builder-validation-requests` job, every 10 minutes while
  creator writes are on: abandons and expires open requests (both over
  `validation_requests_open_key`), deletes requests settled more than 30
  days ago (`validation_requests_settled_idx`) and seen signatures whose
  window has passed (`validator_seen_signatures_expires_idx`).
- Each validator call whose signature verifies inserts its signature
  (`ON CONFLICT DO NOTHING` on the primary key) on the call's own
  transaction, which also carries its claim, lease or verdict; a call that
  inserts nothing is a replay, and a call the node refuses rolls the row
  back with the rest of its work.

A changes submission also reads `shop.items.content_hash` for the
collection's contract on `matic`, by the copy's `(network,
contract_address)` key, after `chain_state` says the copy holds the
contract ("Builder chain state workload"). The feature switch reads, never
writes, `explore_api.feature_flags` (`app`, `document`) and
`explore_api.feature_flags_local` (`app`, `name`, `value`) for app
`builder` on the caller's connection, each by its primary key (or its
prefix), once per publication, submission and validator call, and decides
with `shared::feature_flags` (on only for the boolean `true`); Explore's
flags mirror writes the `builder` document.

Invariants:

- At most one open request per collection
  (`validation_requests_open_key`, unique, `WHERE settled_at IS NULL`).
- A request names 1 to 50 items, has at most three claims, and its claim
  id, claim time and lease are set together; `settled_at` and `outcome` are
  set together.
- Only the open request's current claim, within its lease, settles it.
- Requests die with their collection (`ON DELETE CASCADE`).

Size and bounds, measured at the reference data: about one request a day,
at most 28 in a day. Open requests are bounded by one per collection and by
the seven-day expiry; settled ones by the 30-day retention, so the table
holds a few hundred rows. A seen signature is inserted only after its HMAC
verifies, at most 60 calls a minute per source, and lives five minutes past
its timestamp, so the table holds at most a few hundred rows. `EXPLAIN
ANALYZE` with 17,000 collections, 1,000 requests (200 open) and 600 seen
signatures: the claim is an index scan of
`validation_requests_open_created_idx` with one primary-key probe of
`builder.collections` per candidate, under `LockRows`; the daily count an
index-only scan of `validation_requests_collection_created_idx`; supersede,
abandon and expire scan `validation_requests_open_key` (199 open rows);
retention a bitmap scan of `validation_requests_settled_idx`; the
seen-signature sweep an index scan of
`validator_seen_signatures_expires_idx`.

## Builder review timeline workload

With the review flow on
([the review flow ADR](docs/adr/2026-11-21-builder-review-flow.md)), the
builder writes a collection's review timeline in
`builder.collection_events` beside its curator decisions
(`services/catalyst/builder/src/review.rs`, `curation/events.rs`,
`handlers/review.rs`). No other table is added.

Writers, each under the collection's row lock in its own transaction:

- Recording a validation request writes its start; a first publication
  also writes the publication; a changes submission writes the submitted
  item ids, or an appeal when nothing changed since a rejection.
- A verdict from the current claim writes its event once
  (`ON CONFLICT DO NOTHING` on `collection_events_verdict_validation_idx`)
  and, through the transition table, rejects or reopens the newest
  collection curation in the transaction that settles its request; that
  transaction locks the collection row before the request row, as every
  request writer does.
- A comment and an appeal take a transaction advisory lock on the writing
  wallet, count that wallet's comments or appeals of the UTC day across
  collections and the collection's own of the writer's `actor` side, and
  insert one event.
- The leased `builder-validation-requests` job writes the give-up error of
  each request it abandons or expires in the statement that settles it.
- A third-party publication writes its curator hand-off once.

Each insert stamps its row after the collection's newest event, so the
timeline's order is the order of the writes.

Readers: a timeline page (a count and at most 200 rows newest first, by
`collection_events_collection_created_idx`); the newest start, a
validation's verdict, a curator decision after a start, the newest event
that isn't a comment and the judged content hashes of the last 50 verdicts,
each over the collection's events; the collection's daily count over its
events of the writer's `actor`; the wallet's daily count over the
partial index `collection_events_creator_text_idx (actor_address,
created_at)` on comments and appeals.

Invariants:

- One verdict event per validation and reason.
- A collection takes at most 200 comments from each side, the creators' and
  the curators', and five appeals in a UTC day; a wallet writes at most 200
  comments and 20 appeals in a UTC day.
- The validator's curation writes set `reviewed_by = 'validator'` and are
  audited in `ops.admin_audit` with the actor `validator`.

Size: the reference data holds no events. A review writes about five
events, comments and appeals are bounded per day, so a collection's
timeline stays in the hundreds. `EXPLAIN ANALYZE` with 17,000 collections
and 300,000 events: a page and its count are bitmap scans of
`collection_events_collection_created_idx` (0.14 ms); the collection's daily
count an index scan of it and the wallet's an index scan of
`collection_events_creator_text_idx` (0.12 ms together); the judged hashes a
bitmap-or of `collection_events_verdict_validation_idx` (0.12 ms); the
newest start, the decision check, the newest event that isn't a comment and
the stamp index scans of `collection_events_collection_created_idx` (under
0.03 ms); a validation's verdict an index scan of
`collection_events_verdict_validation_idx` (0.01 ms).

## Email outbox claims

`social.notification_deliveries` (Social's email channel) and
`shop.item_notify_outbox` (item availability alerts) are claimed in batches
with a 300 s lease: the claim counts the attempt and moves `next_attempt_at`.
The sends of a batch run outside any transaction and can outlast the lease, so
a row can be claimed again while its first claim is still working.

- A claim is named by what its statement wrote: `attempts` for the Shop outbox,
  which never gives an attempt back, and (`attempts`, `next_attempt_at`) for
  Social's, where a held row does.
- The claim is read again by primary key just before each send; a row another
  pass claimed, or that ended, is not sent. The read names the claim, not the
  time left on it: a claim whose lease ran out and that nobody took yet still
  sends, and a single send longer than the rest of its lease can go out twice.
  The queues are at-least-once.
- An outcome is written only on the claim that produced it (`state` or
  `status` still `pending` and the claim's identity), as
  `credits.purchase_receipts` does. A pass counts each claimed row once: by its
  outcome, or as lost to another claim.

The favorite-discount announcement (`shop::coupons::favorites`) reads a user's
recent `item_discounted` notices and inserts the new ones in one transaction
that first takes `pg_advisory_xact_lock(hashtext('favorite-discount-caps'))`,
so the daily cap and the item cooldown are read after any announcement it
waited for. One lock for every announcement: the job runs one at a time, and
the lock is held for one coupon's read and insert.

## Notification writer

`shared::notifications` (`services/catalyst/shared/src/notifications.rs`) is the
one writer of `social.notifications` and its `social.notification_deliveries`
email row, for every producer: Social's own and Shop's sale, royalty, transfer,
rental, on-chain bid (`bid_received`, `shop/src/market/bid_notices.rs`), tip,
favorite-discount, credits and goal notices. Writes use the producer's executor,
so the notice commits with the producer's transaction. Ordinary batches use one
statement and upsert by `id` (or by `(address, broadcast_key)` for keyed notices),
refreshing metadata and occurrence time. Worlds' three quota kinds
(`worlds_missing_resources`, `worlds_access_restricted`, `worlds_access_restored`)
carry an explicit producer persistence policy: one first notice per wallet,
kind and UTC date of block creation, including restoration on a later day.
Social sorts quota notices by wallet; for each notice, the shared writer takes
that wallet's transaction-scoped notification lock before aliasing and
inserting. The locks remain held until transaction completion, in a namespace
distinct from Worlds' quota locks. The writer links the
three exact native notice IDs derived from the block's full creation timestamp
to daily `broadcast_key` values where no daily carrier already exists before
inserting the current notice. A linked row keeps its ID, metadata, occurrence
time, read state and email delivery records; a new daily notice uses the
canonical daily ID. Repeated daily keys leave that first row unchanged.
Aliasing and insertion use the mutation's
transaction and existing notification keys; no table or index is added.
Only a new notification gets a `pending` delivery row, or `skipped` with the
reason when the type has no template or the recipient cannot receive it.
Social owns both tables, reads them and delivers the email;
`with_emailable_kinds!` is the one list of templated types the writer and
Social's templates share.

The [quota notice identity decision](docs/adr/2026-11-21-world-quota-notice-identity.md)
retains a cutover boundary: already closed native blocks or imported rows that
cannot be linked from exact creation facts can overlap with the first daily
notice. This writer does not reconstruct missing timestamps or consolidate all
historical duplicates.

## Social realtime notification workload

Social keeps each notification scope, generation UUID and 24-hour expiry in
`social.community_voice_notifications`. Its case-sensitive `raw_community_id`
text primary key preserves the source cache key, while `community_id` is the
canonical foreign key used for membership and media. Several spellings of the
same UUID may retain independent facts. Non-null fields and identity/scope checks
couple their lifecycle. START upserts one exact key with a new generation; a
45-second default poll reads raw keys in ordered PK pages of 64. It refreshes an
active key's expiry, or clears an inactive/expired key, by exact key plus generation.
A media closure does not identify a raw key; explicit END handles only its supplied
spelling, and other aliases await polling. No SQL lock spans a media or NATS await.
Generation CAS protects metadata from stale cleanup, without making external
media teardown atomic with a competing START. The raw primary key supports all
runtime reads/writes; expiry is checked in the bounded pages, so it needs no
separate expiry index.

`social.event_payloads` is an optional immutable transport cache for community
voice metadata whose event exceeds the existing 64 KiB NATS admission limit.
The writer inserts opaque binary protobuf bytes under a random UUID, capped at
512 MiB and expiring after 24 hours. Normal events require no insert. Receivers
perform one fresh-only PK lookup for an oversized event; separate snapshots cannot
overwrite each other. Private-call credentials never use this relation. The
`event_payloads_expiry_idx(expires_at,id)` supports ordered deletion of at most 64
expired rows with `FOR UPDATE SKIP LOCKED` per polling pass. This relation does not
record delivery, retry, or replay work.

The expected hot set is tracked active raw voice keys plus oversized events
published during the preceding day, rather than all communities or subscribers.
Membership fanout uses set probes of at most 256 subscriber addresses per SQL
statement. A community voice update snapshots eligible subscribers and completes
all membership reads before emitting. Any failed page suppresses the entire
member-scoped update; a public start instead clears all membership annotations and
announces to the whole snapshot with `isMember=false`. A public end skips
membership reads. The snapshot and membership set each hold at most one entry per
eligible subscriber. Production active-room counts, oversized-event frequency and
a 512 MiB payload's memory/latency cost have not been measured; the byte limit is
an admission bound, not a demonstrated capacity. Operators can observe transport
drops through `social_event_delivery_dropped` and retain the existing SQL/job instrumentation.

Private-call accept, reject and end RPCs first run the parameterized scalar query
`SELECT $1::text::uuid` through the existing pool. This adds one SQL round trip per
RPC so PostgreSQL controls accepted UUID spellings and syntax-error messages before
the stricter media identifier check. It reads no application row, takes no row
lock and needs no index. HTTP keeps its own canonical UUID validation and calls
the typed operation directly. Query-only observations are recorded in `METRICS.md`;
they do not establish equal latency with the source's combined lookup.

## Social community ranking and compliance workload

Community ranking reads current membership, posts, places and thumbnail facts in
pages of 100 communities. Five lifetime counters on `social.communities` retain
photos, ended events, event attendees, ended streams and ended voice chats. The
ranking job updates scores for local authoritative communities and preserves their
`updated_at` timestamps for import conflict resolution. Mirrored ranking scores
remain upstream facts. `ranking_tracking_since` bounds local event occurrences
eligible for collection; zero counter defaults do not reconstruct history. The
social-service-ea import copies the lifetime counters and moves
`ranking_tracking_since` to the moment it read them, so the collector counts only
occurrences that end later; it imports no producer receipts. See "Community ranking"
in `tooling/migration/sources/social-service-ea/MAPPING.md`.

The existing leased event collector keeps a scalar source-key cursor and a
recurrence ordinal window. It selects 100 event keys through the existing primary
key before reading schedules, expanding at most 100 recurrence positions per
event or probing receipts. One pass shares a three-second budget across at most
1,024 pages and commits at most 100 new occurrences. Page receipts and lifetime
counter changes commit before cursor advancement. Cancellation, SQL failure and
process restart retain durable deduplication; cursor state is only local work
progress. Full cyclic revisits reconsider backdated inserts, duration edits and
appended recurrences. No end-time watermark hides these changes. A long catalogue
or recurrence list can take multiple minute passes; these bounds do not establish
ranking freshness in production.

`social.community_ranking_events` retains local producer receipts with primary key
`(kind,event_key,community_id)`. One photo may contribute to several communities;
receipt insertion and counter changes share a transaction. Receipts have no expiry.
External decoded events preserve the upstream consumer's repeated increments,
including its finally-acknowledge behavior on handler failure. The receipt relation
does not turn that transport into an exactly-once consumer.

Community deletion probes `community_voice_notifications.community_id` and
`community_ranking_events.community_id` through their cascading foreign keys.
Both have a leading community-id index. The raw notification key and the ranking
receipt's `(kind,event_key,community_id)` key serve different access patterns.
Synthetic warm measurements and insertion costs are recorded in `METRICS.md`;
they are not production capacity measurements.

Camera uploads retain their multipart basename in `camera_reel.images.original_filename`.
Gallery URLs concatenate the configured API base, row UUID and basename literally;
thumbnail names add `thumbnail-`. Reserved filename characters remain raw in JSON
and redirect Location values, as in the pinned source. To request a complete
filename containing `?`, `#` or `%`, clients must percent-encode its path segment.
Alias downloads extract the UUID and use the existing primary key to resolve the
shared image or thumbnail hash. The nullable column adds no index or backfill:
existing rows retain their hash URLs. Migration `0045_camera_reel_original_filename`
adds the column without replacing rows or blob bytes. Local `/api/files` downloads
apply the camera row's current SQL review state and the shared blob authority.
UUID filename redirects resolve the live non-rejected photo in SQL before returning
the requested filename; deleted or rejected aliases return 404. After storing both
blobs, a new upload releases previous deletion withholding for those hashes only
when a live non-rejected photo references them and no rejected photo does. It
retains moderation rejections and operator or remote denials. Configure
`CAMERA_REEL_BUCKET_URL` as the public API base plus `/api/files` to use this virtual
origin, or route the existing image origin to that handler. A hash-only origin
needs an ingress/configuration adjustment before cutover; it cannot serve the
filename aliases directly. An external public origin is responsible for restricting
its own copies. The local byte route serves complete GET responses, without Range
or ETag support; HEAD returns 404. It does not implement the S3 object API.

Camera upload MIME is retained per photo in nullable
`camera_reel.images.image_content_type`, constrained to the source's accepted
`image/png` and `image/jpeg` values. Both object aliases return that claimed MIME,
including when their detected encoding differs. An upload adds this short string
to its existing row insert; alias downloads select it with the existing UUID
primary-key lookup. The column adds no index, table, pool or extra read query.
Migration `0044_camera_reel_image_content_type` preserves existing rows without
inventing an object MIME backfill. Legacy NULL values and raw hash URLs retain byte-format sniffing. An import
can populate the per-photo value from object metadata; a raw hash alone does not
identify which photo's claimed MIME to use.

New camera uploads start with `ranking_published=false`. After both blobs are
written, one transaction marks the row and applies local photo contributions.
Existing photos receive `true` during migration, preserving the history boundary.
The existing leased minute job keeps two scalar UUID cursors over the partial
`images_ranking_pending_idx`. Each query fetches 100 pending keys before age
classification. Recent and cold sweeps alternate while due, with a frozen
ten-minute age boundary per sweep. A pass visits at most 32 pages under one
three-second budget, including storage and SQL. Cold retries wait an hour after
the full cold sweep; recent sweeps wait a minute. These are bounded candidate
policies, not a production freshness guarantee: a large backlog adds whole-sweep
latency, as measured in `METRICS.md`.

Both blobs must exist before the publication transaction. A candidate one-second
row budget covers both existence checks and publication; repair transactions set
a local SQL statement timeout from the remaining row budget. The direct upload
finalizer keeps its existing timeout behavior. A row error or row-budget timeout
logs and advances that pending row so later rows can proceed and a later sweep
can retry it. Job cancellation or the shared pass deadline retains the in-flight
row and unvisited tail. Restart resets only the two local cursors and delays. Durable markers and receipts prevent repeat
contributions. Missing blobs retain their pending rows for later completion;
nothing is expired or marked published merely to shrink the backlog. Deletion
does not decrement lifetime counters. A failed best-effort publication followed by
photo deletion before repair can lose the contribution.

Community create and edit compliance share `social.community_compliance_cache`
through the existing pool. Its primary key is `(model,input_hash)`, where the hash
is 32 bytes of SHA-256 over the source's name, description and image-digest
serialization. Rows store the whole validated provider result, including rejected
content, for two hours; they do not store the input text or image. Reads require a
fresh expiry. The expiry index supports removal of at most 1,000 expired rows per
hour, rechecking expiry to preserve concurrent refreshes. Provider failures are not
cached. Cache-read SQL failures remain handler failures; a cache-write failure is
reported by the source's compliance-unavailable branch.

The compliance adapter retains one lazy Outbound provider profile per community
State. Its 600-second SDK budget ends at response headers; a progressing body may
continue beyond that budget. The native connect and read inactivity budgets are
10 and 300 seconds. Provider bodies have no separate 4 MiB cap. Source-paired
factory/SDK and native-fetch probes cover these boundaries, missing versus empty
credentials and compliance metric outcomes. Delayed DNS, combined network phases
and deployed providers remain unverified; the probes do not establish exhaustive
provider equivalence.

## Place creator filter workload

`GET /api/places`, `/api/map/places` and `/api/destinations` filter by
`creator_address` as an OR of three lowercased equalities over
`explore.place` (`places/query.rs` `CREATOR_FILTER_EXPRS`): the served column,
`raw->>'metadata_creator'` and `raw->>'creator_address'`. Each has its own
index (`place_creator_idx`, `place_metadata_creator_idx`,
`place_raw_creator_idx`), so the filter is a BitmapOr of three index scans.
With `only_served_creator=true`, `GET /api/places` keeps the column leg alone:
one equality probe of `place_creator_idx` per request, sent by the sites tip
screen once per tip shown. The probe returns only the rows whose column is
that wallet, however many scenes name it in their metadata. The parameter adds
no index and no write.

The object pass of `catalyst schema migrate` builds the three indexes in the
migrate transaction, not concurrently, so every write to `explore.place` (the
places mirror's and the scene derivation's among them) waits until that
transaction commits. The build time is unmeasured. To build them outside that
window, run beforehand, outside a transaction, with the same definitions as
`schemas/10_explore.sql`:

```sql
CREATE INDEX CONCURRENTLY place_creator_idx ON explore.place (LOWER(creator_address));
CREATE INDEX CONCURRENTLY place_metadata_creator_idx ON explore.place (LOWER(raw->>'metadata_creator'));
CREATE INDEX CONCURRENTLY place_raw_creator_idx ON explore.place (LOWER(raw->>'creator_address'));
```

The object pass checks the schema-qualified index name only and creates only
the objects the database lacks, so it then skips the three. Before migrating,
verify `pg_index.indisvalid` for each and compare
`pg_get_indexdef(indexrelid)` with the schema. A failed concurrent build
leaves an invalid index of that name: drop it and rebuild it before running
migrate.

## Community place ids

`social.community_places.place_id` holds a places catalogue id or a world name,
lowercased on every write (REST add, community create and edit, federated add)
because explore keys both lowercased. Until the release below runs, a row written
before this rule still answers: an add skips a place held in another case, removal
and the edit's held-place diff match `lower(place_id)`, and an edit lowercases the
places it keeps in place (adder and time kept) in the same transaction as its
removals and inserts.

The release script `schemas/releases/community-place-ids-lowercase.sql` collapses
case variants of one id in a community to one row (the lowercase spelling, else
the earliest added) and lowercases the survivor. It also adds the check
`community_places_place_id_lowercase` (`place_id = lower(place_id)`, declared in
`schemas/40_social.sql` for a new database) as `NOT VALID` when missing and
validates it after the merge, so no later writer stores another case. Run it after the updated
binaries replace every old replica: an old replica's mixed-case write fails once
the check exists. It needs no maintenance window, sets a 10 s `lock_timeout`,
holds an exclusive lock on the table while its first run adds the check, and is
rerunnable. Rollback needs the matching backup.

## Shared social registry profile facts

RPC and community profile readers share `social.registry_profile_cache` through
one existing pool. The primary key is the source registry cache key. A single
read writes the requested wallet key; a batch writes the public `avatar.userId`
key. Public profile identity never replaces the actor used for authorization or
relationship storage. Batch reads retain cached-first order and newly fetched
aliases, including duplicates admitted by the pinned source registry.

Each successful write retains the minimal public profile for 600 seconds, measured
by the database clock. Reads ignore expired rows even if cleanup is delayed.
Missing or invalid profiles are not cached. Accepted content updates do not
invalidate these facts; the source retains its previous value until expiry. The
six V1 profile-enriched community reads (community listing, members, bans,
community requests, member requests and posts) propagate cache-read failures to
their handler error boundary. Consumers that intentionally use the best-effort
profile wrapper retain that behavior. V1 members, bans and community requests
omit unresolved profile rows after database pagination, preserving the database
total; their V2 responses retain those rows without profiles. Post-author and
strict single-owner behavior remain separate. Cache writes are best effort: a
batch first uses one set write and retries individual keys if it fails, so one
failed key does not prevent successful keys from being retained.

The workload consists of indexed key/`ANY` reads, existing active-pointer/profile
lookups on misses and bounded page writes. No external await occurs inside an SQL
transaction. `registry_profile_cache_expiry_idx(expires_at,profile_key)` supports
the existing one-second leased expiry job, selecting and deleting at most 1,000
expired rows per pass. Delayed cleanup affects storage growth, not freshness.
Production new-key rates and sustained reclamation capacity remain unmeasured.
An authoritative cutover must import cached values with their remaining TTL or
drain the source cache before switching readers; this runtime procedure is not
established by the local reader and migration tests.

A newly inserted referral performs one recent-invitation query by referrer,
ordered by `created_at DESC` with a result limit of two. The existing
`referral_progress_referrer_idx(referrer,status)` supports its equality filter;
the database sorts matching history to select the two newest rows. The result is
bounded, while the scanned history grows with that referrer. A query failure after
the insert retains attribution and reaches the source handler's error boundary.
Configured timing/IP Slack calls occur after insertion and the hundred-invite
alert after the grant and accepted notification; no external await holds an SQL
transaction. Each complete Slack effect has a ten-second absolute deadline, at
most three attempts and a two-second Retry-After cap, including shared provider
permit and pause waits. A failure retains the committed state and is swallowed
at the existing boundary. Same-referrer retries exit before alert delivery.
These timing limits deliberately differ from the pinned source SDK defaults.

Registry cache keys retain the requested spelling, including case; batch key
uniqueness is case-sensitive. Only the physical content-pointer lookup normalizes
case and resolves one document per normalized pointer. Batch cache-hit matching
compares the normalized public user ID to each requested key lowercased, while
single-read errors retain the original requested key. This keeps mixed-case cache
facts separate from authenticated wallet normalization and from the public ID.

Community analytics reuses the configured Social analytics adapter and Outbound
client. It adds no SQL storage, delivery receipt, retry queue or transaction that
waits for HTTP. Join and opposite-request acceptance report the removed request
ID when one exists; no ID property is sent when none exists. Making a community
public reports the IDs of removed non-banned `request_to_join` rows, including
historical status values, as the pinned source adapter's acceptance query does.
That write can return one ID per matching request, so its returned data and
analytics payload grow with that community's matching requests. The regression
covers two accepted rows and one retained banned row; sustained large-community
load is unmeasured. Analytics fetch failures do not change the mutation response.

Client community writes retain the pinned Social source's commit boundaries.
BAN commits membership removal, then removal of that wallet's likes, emits
analytics, commits the ban, and removes its requests. A later failure preserves
completed stages; voice eviction, member-status publication and the ban
notification follow successful request removal. These are separate statements
on the existing pool, with no transaction around external delivery. Updating a
community commits its fields before thumbnail and place changes. Place removal
and insertion commit separately. Changing privacy to public then accepts
non-banned join requests in its own transaction: membership insertion and request
deletion roll back together on failure, while the earlier privacy change stays.
The atomic join-and-remove-requests operation remains separate from these
workflows. Trigger-injected regressions cover one affected member, like and
request, plus place replacement; they do not measure concurrent cutover or
large-community workloads.

## Private voice pending and media workload

`social.private_voice_chats` records call identity and both parties. Absence of
participant rows means a pending intent; accepting inserts both participants
atomically. Only pending creation commits a call without participants. It
normalizes and sorts both wallets, acquires their transaction advisory locks,
and probes pending rows in a fresh statement under explicit `READ COMMITTED`,
including when the role default is stronger. Those locks enforce one pending
per wallet across both roles. Pending expiry, rejection and disconnect delete
whole pending calls; media cleanup deletes whole media calls and cascades their
participants. No path removes the last participant while retaining its call.

Live media presence still refuses a new Social call. Historical or expired media
can coexist with a new pending intent until its own lifecycle removes it. The two
nonunique address indexes support the caller/callee membership probes without
constraining that history. Pending creation does not delete media. Expected
traffic is low-rate two-wallet writes and indexed existence probes, with at most
one pending per normalized wallet; retained media depends on its connection and
cleanup lifecycle. Capacity and production latency are not established by the
functional tests.

Wallet-scoped media probes use `private_voice_chat_participants_address_idx`
and `community_voice_chat_users_address_idx`, both nonunique B-trees on
`address`. These are separate from the pending-call party indexes. They retain
every status so expiry predicates can use their existing timestamps without
time-dependent partial indexes. See the [wallet probe measurements](METRICS.md#wallet-presence-and-world-quota-lookups).

The object pass builds missing wallet indexes in the migration transaction,
blocking writes to the indexed tables until the transaction commits. To build
ahead, run each definition from `schemas/40_social.sql` with `CREATE INDEX
CONCURRENTLY` outside a transaction. Migration, bootstrap and schema status
check the index name only. Before migrating, verify `pg_index.indisvalid` and
compare `pg_get_indexdef(indexrelid)` with the schema. Drop and rebuild an
invalid or mismatched index before relying on it.

Community detail, listing and member-request reads fetch voice status separately
through the existing comms `VoiceDb` on the same pool and presence configuration.
An ordinary page uses one primary-key-bounded bulk read for its community IDs;
core community query errors remain fallible. Voice-query errors become idle
statuses, matching the pinned companion's SQL catch. Active-room filters and the
active-room endpoint first read all active rooms; an empty or failed voice read
returns an empty response before community SQL. This all-room query still grows
with stored voice presence. These local SQL catches do not describe direct
HTTP-provider errors in the separate Social deployment.

Signed community listings, members, bans and member-request summaries propagate
relationship-query failures through their handler boundary on the existing pool.
Members and bans read relationship facts before V1 profiles, including empty
pages; anonymous listing and member reads omit those relationship queries.
Community-request rows carry `friendshipStatus: NONE` without a relationship
read. Ordinary signed community pages use the existing accepted-friend read and
at most three matching member addresses per community; no index or storage was
added. The legacy best-effort friendship-status wrapper remains available to
its existing consumers outside these community reads.

Member-request summaries read the pending request page and its total before any
community lookup. An empty raw page returns immediately. A nonempty page adds
one community-summary query bounded to its community IDs, followed by the
existing relationship read even if every community is inactive or bans the
caller. Voice and profile enrichment operate on surviving summaries. Results
follow the saved raw request order, and total/page metadata still describe all
pending requests; visibility filtering can leave a page empty. These statements
use the same pool without a transaction or a repeated read of request rows.

Signed V1 member and ban rows retain `lastFriendshipAction` and `actingUser`
from the existing latest-action query, including SQL null when no action exists.
Their numeric status uses those same facts; this adds no SQL statement, table,
index or pool. Anonymous members omit the aliases and relationship read, and V2
returns only the numeric status. The pinned source's complete response bodies
are compared for accepted, sent/received requests, absent friendship and empty
history, with V2 and anonymous controls; no performance change was measured.

## Message router workload

The community chat message router (`catalyst-message-router`, its own process with its own
pool, `MESSAGE_ROUTER_DB_MAX_CONNECTIONS`, default 4, 5 s statement timeout) reads social's
community tables by shared SQL and writes nothing. Per routed packet (a community chat message
or reaction, at most 10 per sender in a burst and 5 per second sustained) it runs one statement
with two parts:

- membership: `EXISTS` over `social.community_members` on `(community_id, member_address)`,
  one probe of `community_members_pkey`, whatever the community's state;
- recipients: `ARRAY(...)` of `social.communities` by `id` (its primary key), `active` and not
  `suspended`, joined to the community's `social.community_members` rows through the
  `community_members_pkey` prefix, every member but the sender, `lower(member_address)`. The
  result is the community's member count, which the router publishes in batches of 100
  identities.

The router routes at most as many packets at once as the pool has connections, so a packet
never waits for a connection; one that finds every routing slot taken is dropped and counted
`overloaded` instead of timing out on the pool.

Inputs are a community uuid from the packet topic and the sender's LiveKit identity, lowercased
(member addresses are stored lowercase). No table, index or column is added. Changing a column
either query reads updates this section and the root `AGENTS.md` comms ownership in the same
change.

## Native referral login workload

`POST /social-api/v1/client-login` derives the invited wallet from ADR-44 signed
fetch. Its signed metadata contains `loginId` and `occurredAt`; the timestamp
limits admission to the preceding 24 hours with five minutes of future tolerance.
The request itself still passes the 60-second signed-fetch window.
The client preserves these values across retries and signs each request afresh.
The occurrence timestamp bounds replay acceptance, while login-day accounting
continues to use the database's UTC processing date.

Most logins have no referral attribution and require only the indexed invited
wallet lookup. For an attributed wallet, `social.referral_login_receipts` stores
one receipt keyed by `(invited_user, login_id)` in the same transaction as the
login-day update or grant and its accepted notification/email delivery row.
Duplicate receipts do not evaluate the threshold again. The FK to referral
progress shares its deletion/restore lifecycle and cascades on deletion.

Under the invited-user row lock, admission caps distinct new IDs at 120 per
wallet in a rolling 24-hour window of server `received_at` values. A duplicate
does not consume another slot. Finished or rejected referrals return success
without adding receipts; banned referrers are a no-op on this native ingress,
without exposing their identity or stored IP. Those acknowledged login
observations are not retained or replayed if the ban is later lifted; a new
login observation is required. The referrer-wide advisory lock
is acquired only when the login can grant a tier, after receipt checks and
login-day processing. Lock or statement timeouts return a retryable 503.

Expiry is the later of server reception and signed occurrence, plus 24 hours.
Backdating cannot shorten quota retention. Future-dated events can retain a
receipt for up to 24 hours and five minutes, so retained receipts are not the
same count as the rolling admission limit. The primary key's invited-user
prefix serves this bounded per-wallet count; no separate receipt-time index
is needed. The existing minute worker locks and deletes at most 1,000 expired
receipts with `FOR UPDATE SKIP LOCKED`, using
`referral_login_receipts_expiry_idx(expires_at, invited_user, login_id)`.
Cleanup failure is logged and does not skip the reward pass. Delayed cleanup
does not extend accepted event age or the admission window. These are
implementation bounds, not measured production rates or throughput.

The bootstrap defines this new relation and index. Run `catalyst schema
migrate` before rolling out the new server. On an existing database, the
production migrator creates missing objects from that same definition. Step
`0025_social_referral_login_received_at` also upgrades databases that already
have the earlier receipt table without `received_at`, preserving its rows,
keys and original expiry timestamps. Each backfilled timestamp uses the UTC
server clock after the DDL lock is acquired; future inserts use the same
server-clock default. Existing `received_at` values remain unchanged. The step
is recorded once and a second migrate does not change the timestamps. The
volatile default can rewrite the table under the DDL lock; no production-sized
migration duration has been measured.

Both receipt cleanup paths require `expires_at` to have passed and
`received_at` to be at least 24 hours old. This preserves the backfilled quota
window even when a legacy expiry is already in the past. The effective
retention for such upgraded rows is at least 24 hours from each row’s
backfilled timestamp. The
workload remains the existing per-wallet receipts; no new table or index is
added, and no receipt or referral progress is reset.

Referral attribution serializes quota decisions with a transaction-scoped
referrer/IP advisory key; count and insertion share that transaction. The IP is
the actual TCP peer unless an explicitly trusted backend proxy supplies one
valid overwritten X-Real-IP. New facts use canonical addresses; the count uses
guarded inet equality over historical text, including mapped IPv4 aliases.
Malformed historical values remain stored and do not abort the count. The
existing referrer-leading index bounds the prefix; alias conversion is still
per matching row and has a measured CPU cost (see METRICS.md). No index on the
stored IP text serves this inet comparison, so the schema defines none. Finalizing
a referral serializes its referrer and counts the milestone before committing
the grant. A grant that reaches a reward tier records it in the nullable
`referral_progress.reward_tier` in the same transaction. Optional milestone Slack alerts occur after commit. At most eight such tasks
per adapter are admitted before spawning; saturation drops and logs the alert.
Admitted effects retain the ten-second deadline. Reward requests run in the existing
leased worker after login recording commits; they do not delay login acknowledgement. One nullable receipt per milestone stores a
pre-POST `reward_requested_at`, confirmed provider `reward_response` and
`reward_retry_at`. The expected workload is at most one receipt per milestone,
with a 64-row due batch every minute; a tier with an empty supply is asked once
an hour, plus once per new grant; this bound is not a throughput measurement.
The partial due index excludes completed and ambiguous requests. A session
advisory guard serializes attempts without an open transaction across HTTP; its
connection closes on cancellation.

Configuration failures leave the request unclaimed. After the POST claim commits,
transport errors, non-success statuses, malformed replies and a crash before
response persistence leave an ambiguous receipt that is never automatically
reissued. Operators must reconcile the outcome before restoring it to pending or
supplying a confirmed response. A held claim with no stored response stays
quarantined until an operator clears `reward_requested_at`. A successful reply
`{"ok": true, "data": []}` means the tier's campaign has no stock left ([greeter-dapp
reads it as "No Stock"](https://github.com/decentraland/greeter-dapp/blob/30631bd10335f6f89f708829c26c3d679f9a626f/src/api/Rewards.ts)): the claim is cleared and
the tier's other unclaimed rows without a stored response move one hour ahead
in their current order, through the partial due index, with the answered row
placed last. A reply for a new grant moves only rows that are due or new, so a
row already waiting keeps its time; a reply for a waiting row also moves every
row due within the hour. One request per hour therefore covers the tier, each
asking the next row, plus one per new grant on arrival, until its campaign is
restocked. After restocking, operators may clear
`reward_retry_at` on those rows to retry sooner. Additive step `0024_social_referral_reward_receipt`
imports previously confirmed object-valued `reward_paid` responses, including
receipts with missing or invalid image metadata, and quarantines uncertain pending
markers. A confirmed receipt with unusable image metadata remains confirmed and
needs metadata repair for image delivery; it must not authorize another POST. This avoids automatic duplicate issuance but cannot guarantee
exactly-once external delivery.

`reward_paid` retains the historical `{tier, reward, notified}` receipt while
outstanding effects remain. A confirmed response permits the worker to retry
local completion without issuing another reward. Image persistence, the native
notification and email delivery row, and clearing `reward_tier`/`reward_paid`
share one transaction. A SQL failure rolls back those effects together. An
imported receipt already marked notified does not send another notification.
Images remain unique per referrer and tier. External reward issuance still
cannot be made exactly once without a provider idempotency contract.

Community membership mutations use one PostgreSQL session advisory guard per
community on the shared pool. BAN, direct join, request acceptance, bulk public
acceptance, the SQL phase of ownership transfer and every federation role action
(join, leave, role, ban, unban) serialize under that guard. A federation action
that grants membership re-checks the active ban inside its guarded transaction,
so a ban committed after its pre-check refuses it.
BAN retains separate committed kick, unlike, analytics, ban and request-removal
phases. Ownership NAME validation precedes its guard; external notification,
voice and provider awaits follow release. SQLx 0.9 native acquire already owns
its cancellation cleanup. Acquisition has one absolute one-second budget
covering pool checkout, temporary BEGIN, SET LOCAL, native acquire and COMMIT.
The local server lock timeout is 750ms; the connection is marked close-on-drop
until COMMIT is confirmed, then disarmed synchronously. This bounds waiting
backend retention while preserving the same connection, autocommit and previous
GUC values after success, including a pool of size one. Normal release remains
native guard Drop. These limits strengthen coordination and bound contention;
the separate source commit phases remain independently committed.

Private media credentials serialize same-call writers before a plain party read,
then take sorted wallet transaction locks before locking/upserting the call.
A conflict preserves its existing parties, creation time and prior participants.
Pending expiry remains effective while a media writer waits for a wallet.

### Durable world admission edits and stable bans

World scene bans use `<world>:<base parcel>` keys; Genesis bans use the place
("Scene bans" below). The release script `schemas/releases/world-scene-ban-keys.sql` consolidates active and retained
world scene keys, keeping the newest ban when aliases overlap. It removes mapped
legacy aliases so an unban cannot leave a hidden effective ban. Unmapped rows are
retained. The existing retired-scene table supplies mappings during its configured
retention period; a live world scene whose deployment is positively absent is
removed during maintenance. Authority errors remain undecided.

Access edits commit a unique revision and database-clock cutoff to
`social.world_access_rechecks` in the same transaction. Community closures persist
retry intent before their advisory wakeups. Maintenance shares one room inventory
between 16 due edits and a rotating batch of 16 live worlds. Cutoffs stay after
success so an old token cannot regain access by reconnecting. World tokens carry
additive signed authorization attributes bound to world, wallet, room and mint
start time. The short `FOR SHARE` stamp orders against existing access writers.
The `dcl.worldAuthorization` participant attribute survives normal client metadata
replacement. Previously issued signed metadata proofs remain readable when the
attribute is absent; an invalid present attribute fails closed. Legacy unsigned
tokens and key rotation may require a fresh mint after an access edit. Existing main ownership, ENS and scoped grant policy
still decides admission.

The caller secret budget keeps the existing `attempts/window_start` table and
configured limit. Mint, adapter and scene-host paths share it. Attempts charge
before verification; cancellation keeps the charge until expiry. Non-invalid-secret
answers refund only their exact charged window. Expiry cleanup deletes in batches
of 1,000 rows and continues while a batch is full. The 10-second sweep budget is
checked between batches, so an in-flight batch can overrun it; it is not a hard
deadline. This does not add a cross-caller world ceiling.

For rollout, stop all old API and scene-host replicas before running `catalyst schema migrate` and then applying
`schemas/releases/world-scene-ban-keys.sql` with the administrative database role, then start the updated binaries. `catalyst serve` refuses startup while active or retained
world scenes still have mapped entity-id bans awaiting this conversion; fresh databases and
unmapped bans do not require it, and Genesis bans have their own release ("Scene bans"). Old binaries cannot enforce the
new stable ban keys. A binary-only rollback is not supported after rekeying;
restore the matching pre-migration database backup. Do not reset a database.

### World admission SQL and completed access checks

World admission stamps and shared-secret refunds each use one versioned SQL
function. The function names include their signature, settings and body hash.
The schema object pass installs the functions on existing databases. Run
`catalyst schema migrate` before starting the new binary; `catalyst schema functions`
also prints their administrative installation SQL. Existing function versions remain
available to old binaries during a rollout. Admission returns unavailable if its
required functions are missing.

The stamp retains `FOR SHARE`. It must wait for non-key access updates from older
binaries as well as newer access writers. A function-local 500 ms lock timeout
restores the caller's setting after success or failure. A one-second client deadline
bounds the stamp and refund wait, including pool acquisition. The server retains
the pool's configured statement timeout; a client timeout does not prove that a
dispatched server statement stopped. Stamp timeouts return unavailable, and a
refund timeout leaves the reservation to expire unless its dispatched refund completes.
Refunds lock and modify
only the exact caller window charged by the reservation; the positive-attempt
constraint and the existing table layout remain unchanged.

A completed world access check retains its revision and authorization cutoff, but
sets `next_attempt_at` to PostgreSQL infinity. Completion compares both the revision
and the exact claimed schedule, and checks that the lease is still unexpired after
acquiring the row lock. A newer edit, later claim or same-revision community wakeup
cannot be consumed by an older pass. Completion-write failures are logged and leave
retry intent intact; they do not stop the remaining batch or the live-world sweep.
Community closure advances the schedule with `LEAST`, including completed rows. The live-world sweep still reads retained
cutoffs. After completion, stale-token re-enforcement relies on that rotating
sweep rather than repeated due-queue work: visiting all live worlds takes
`ceil(live_worlds / 16)` maintenance ticks (approximately that many minutes at
the normal 60-second cadence). Outages and slow calls can extend the wall-clock
latency; this is not a guaranteed deadline. The application decodes only finite
claimed schedules and never decodes infinity as a Rust timestamp. This change adds
no migration column and does not relax the stable-ban migration's coordinated
rollout requirements.

## Segment webhook events workload

`POST /events-notifier/forward`, `/forward-web` and
`/forward-onboarding-checkpoint` are the Segment destination webhooks the
events-notifier served. The first two store the event they accept as one row of
`social.client_events`, inside the request, after the signature, the context
checks and (client events) the auth chain verified. Writers are those two
handlers at the destination's delivery rate: the explorer reports a
`move_to_parcel` per parcel crossing and the distance and height events on
thresholds, so the expected order is one row per active player per minute; no
production rate is measured. Readers are consumers scanning forward in
insertion order (`seq`) from a cursor of their own (the badge processor, below)
and the purge;
the trigger `client_events_notify_trigger` announces each stored row's identity
columns (never the metadata) on the `social.client_events` channel for
listeners outside the request path.
That channel is a data-exposure surface: Postgres grants `LISTEN` to every
role that can connect, so each such role receives the wallet, the IP, the
anonymous and session ids, the realm and the event names of every stored
event; the database's roles are the node's own and the flagging service's, and
a role granted to anyone else reads this feed. The identity columns are
bounded at 512 bytes each and free of control characters by the parsers (a
longer or control-bearing optional value is dropped, such a `messageId`
refuses the event), so the escaped payload stays under `pg_notify`'s 8000
bytes and the key under the index's limit.
A row is about 0.3-0.6 KB: `metadata` holds the sub-type part only (parcel,
emote, passport, distance and step count, height, runtime; the web identify's
agent, page and locale). The auth chain is verified at the ingress and not
stored: no consumer reads it.

Invariants: `key` is Segment's `messageId`, so an at-least-once redelivery
inserts nothing (`INSERT ... SELECT ... WHERE NOT EXISTS` on the key, then
`ON CONFLICT (key) DO NOTHING` for a concurrent duplicate; the check comes
first so a redelivery draws no `seq`); `address` is the
owner of the auth chain the event carried (client: the chain proves that the
wallet once delegated to a key, not that it sent this event, so a consumer
reads the row as a claim about the wallet, not by it, and never flags a
wallet on `source = 'client'` rows alone) or `traits.ethAddress`
(web), lower-cased and checked by the table; rows are immutable; `reported_at` and
`received_at` are the client's and Segment's clocks and `created_at` the
node's. Nothing references an event and an event references nothing: no FK.
Deletion is the `client-events-purge` job only: hourly, leased, it deletes rows
whose `created_at` is older than `CLIENT_EVENTS_RETENTION_DAYS` (default 30)
in batches of 5,000 keys through `client_events_created_idx (created_at,
key)`, at most 200 batches a pass (a million rows an hour, some 280 inserts a
second sustained). The badge processor's cursor stays above the purge horizon
while it runs: it passes rows seconds after their insert, so the purge only
reaches rows a stopped processor never read (their badges are then not
counted, which is the accepted cost of the retention).

The bootstrap (`schemas/40_social.sql`) defines the table, the indexes and the
trigger; an existing database gains them from the object pass. Step
`0038_social_badge_processor` adds `seq` to a table that predates it as a
nullable column, then its default (`nextval` of `social.client_events_seq`,
named as text so the step precedes the object pass that creates the
sequence): both change the catalog only, no row is rewritten, and the kept
rows keep a NULL `seq` (they precede every cursor, which starts at the head).
Both take ACCESS EXCLUSIVE on the table, and `migrate` runs the steps and the
object pass in one transaction, so the lock is held until it commits: reads,
the webhook inserts and the purge all wait for the rest of the migration.
The object pass then builds `client_events_seq_idx` (`seq`) and
`client_events_session_moves_idx` (`address, session_id, seq` over
`move-to-parcel` rows), both partial on `seq IS NOT NULL`, in that
transaction, one heap scan each with nothing to sort. On 2M
synthetic rows (822 MB, about two months at the expected rate) the step took
22 ms and the two builds 0.24 s and 0.35 s with a warm cache; the identity
column it replaces rewrote the same table in 27.7 s under ACCESS EXCLUSIVE.
To take even that off the migrate window, add the column by hand first
(`ALTER TABLE social.client_events ADD COLUMN IF NOT EXISTS seq bigint`, the
step's first statement, without the default: the sequence does not exist
yet), then build both indexes with the definitions of `schemas/40_social.sql`
and `CREATE INDEX CONCURRENTLY`; `migrate` then sets the default, creates the
sequence and skips the indexes (a failed concurrent build leaves an invalid
index: drop it before retrying).
`client_events_seq_idx` serves the cursor scan and
`client_events_session_moves_idx` traveler's read-back of one session.

## Onboarding checkpoints workload

`POST /onboarding/checkpoint` and `GET /onboarding/pending-nudges?sequence=1..3`
(`services/catalyst/explore/src/api/onboarding.rs`, bearer `ONBOARDING_API_KEY`)
keep the auth server's onboarding component (`decentraland/auth-server`
`src/ports/onboarding/component.ts`, at 08461d2b) in
`explore_api.onboarding_checkpoints` (`schemas/11_explore_api.sql`) over the
explore pool, so every `apis` replica the gateway picks reads what any other
wrote and a restart loses nothing. Writers: the auth server's checkpoint posts
(1-7 per onboarding user) and the Segment `/forward` webhook's CP7 for a
verified wallet (`social::segment_webhooks`), each a request. Reader: the
mailer's poll of the nudge list. No production rate is measured; the expected
order is one row per onboarding user and checkpoint reached, at most 7 per
user, about 150 bytes plus the metadata (at most `MAX_METADATA_BYTES`, 4 KiB,
as compact JSON; checked by the handler).

Invariants: one row per `(user_id, checkpoint)` (the unique key);
`reached_at` is the first `reached` and never moves; `completed_at` is set
once, by `completed` or by reaching the next checkpoint; email, wallet and
metadata are only filled in (`COALESCE`), never cleared; `wallet` is stored
lower-cased (checked). A checkpoint is one transaction: the wallet's
resolution (a `wallet`-identified checkpoint without an email takes the user
and email of the lowest checkpoint, then the oldest row, bound to that wallet
with an email), the `INSERT ... ON CONFLICT (user_id, checkpoint) DO UPDATE`
and the completion of the previous checkpoint; concurrent reports of one
checkpoint from several replicas meet on the key. A wallet-identified
`reached` that resolves to no email inserts no row (no nudge could reach it),
as before. `id` is the insertion order: the nudge list's order and the
resolution's tie-break. Nothing references a row: no FK.

The nudge read selects each user's highest checkpoint that is open, has an
email and was reached before `now - 12/24/36 h`: the candidates through
`onboarding_checkpoints_pending_idx` (`reached_at`, partial on `email IS NOT
NULL AND completed_at IS NULL`, the open rows only), the later-checkpoint
probe through the unique key, sorted by `id`. The resolution reads
`onboarding_checkpoints_wallet_idx` (`wallet, checkpoint, id`, partial on a
wallet and an email), one row. The upserts and completions go by the unique
key. A test checks both reads' plans with sequential scans priced out.

Retention replaces the in-process cap (10,000 rows, the oldest evicted
first), which only bounded memory: a row is deleted `RETENTION_DAYS` (30)
after it was first reached. The nudges fall due at most 36 h after the latest
checkpoint, so a row that old serves only a late wallet resolution, and
without a bound the open rows of users who stopped would make the nudge
list grow forever (the node records no sent nudge, below). Every `reached`
write deletes, after its commit, those of the 16 oldest rows by `id` that are
past the retention (`FOR UPDATE SKIP LOCKED`, so two replicas never wait on
each other); `reached_at` follows `id`, so expired rows are at the head of
the primary key and the sweep reads 16 index entries. Sixteen per insert
outruns the rate at which rows expire unless the inserts fall by more than
16 times within a retention; a failed sweep is logged and the next write
retries. Clients see the same contract: rows unseen for a month leave as the
oldest rows did under the cap, with no fixed row count behind it.

Differences from the auth server, kept from the in-process store: no
`email_nudges` table (the node runs no nudge mailer, so no nudge is marked
sent and the list holds every due user until they move on, complete or
expire); `id_type` and `source` are validated and not stored (nothing reads
them); a wallet-identified checkpoint binds the identifier as the wallet even
when the body carries an email; ties in the resolution go to the oldest row.

The table and its indexes are new objects: the object pass of `catalyst
schema migrate` creates them on a stamped database (a step under
`schemas/migrations/` may not create objects), with no rewrite of any
existing table. Checkpoints the in-process store held before the upgrade are
not carried over.

## Credits wallet flags workload

`credits.wallet_flags` (`schemas/60_ops.sql`) is the multi-accounting flag
notified on the `credits.wallet_flags` channel, `{action: "flag", addresses,
source, ip}` (`shop/src/credits/wallet_flags.rs`), or posted through the
admin, `POST /credits/admin/flags {addresses, source, ip}` (the shape the
events-notifier posted to the credits server's `/flag`): one row per flagged
wallet, keyed by address, with the source that raised it, the IP it reported
and the wallets it was linked with (`linked_addresses`, the body's list). The
node runs no detector: it keeps the flags it is told of.

Writers are the leased `credits-wallet-flags` listener (where
`OPS_WRITES_ENABLED` is on) and the admin's `POST /credits/admin/flags`, the
same upsert per address with one `ops.admin_audit` row per wallet in the same
transaction (the listener's actor is `pg:credits.wallet_flags`), the notified
or admin unflag (`DELETE /credits/admin/flags/{address}`) and the credits
operator's unblock
(`admin_store.rs` `admin_set_blocked`), which deletes the wallet's flag in the
transaction that clears its block. Readers are the credits claim (`EXISTS` by
address, folded into the captcha claim and the balance reports as
`is_blocked_for_claiming`; the spend and the reservation read the operator's
block alone, so a flag never holds credits a wallet has), a studio's grant
(`studio_grants.rs`, `EXISTS` by address under the studio's lock, after the
studio's own checks) and the admin list
(`GET /credits/admin/flags`, by address or paged by `flagged_at`). Rows are
small and few: a flag per wallet reported.

The channel's writers are whoever can connect: Postgres grants no privilege on
`NOTIFY`, so every role of the database can raise or release a flag, and the
listener applies it as an audited admin action. The roles are the node's own
and the flagging service's; a role granted to anyone else can flag wallets, and
a flag raised while no listener is connected is lost. A queue table under `GRANT
INSERT` to one role, or a `SECURITY DEFINER` function, would name the writer
and keep the flags raised while no listener is up: the next step if the
database gains other roles.

Invariants: a flag is a signal, not a verdict: it holds the credits claim and
refuses a studio's grant to the wallet, nothing else, and the admin's unflag
or the operator's unblock deletes it; nothing
else does, and a flag never expires. A wallet has at most one flag (the
primary key); flagging it again keeps `flagged_at` and takes the new source,
IP and links. Addresses are lower-cased and checked by the table; the handler
normalises the body's. The bootstrap defines the table; an existing database
gains it from the object pass, so no step exists.

## Credits studios workload

`credits.studios`, `credits.studio_operators` and
`credits.studio_budget_entries` (`schemas/60_ops.sql`;
`shop/src/credits/studios.rs`, `studio_grants.rs`) hold credits-server's
studios: scene studios that give Credits out of a budget an operator assigns.
A studio has a name (unique ignoring case) and a status (`active` or
`paused`); its operators are the wallets that act for it; its budget is a
ledger in USD cents (1 Credit = 10 cents) whose balance is the sum of its
entries. A `deposit` adds, an `adjustment` moves either way, and a `grant`
takes and names the one `credits.ledger` row it credited.

Writers are the operator routes under `/credits/admin/studios` and
`/shop-api/admin/studios` (`CATALYRST_CREDITS_ADMIN_TOKEN`): create, rename,
pause or resume a studio, add or remove an operator, and record a deposit or
an adjustment. Each writes one `ops.admin_audit` row in its own transaction
(`studio.create`, `studio.update`, `studio.operator.add`,
`studio.operator.remove`, `studio.budget`). A studio's own operators grant
Credits to players out of its budget, signed fetch with no admin gate
(`POST /credits/operator/studios/{id}/grants` and its `/shop-api` twin, paced
at 60 a minute per operator wallet and per process, counting only wallets
that act for the studio). Its signature counts over the mount's path or the
credits host's own route, never a foreign prefix ending with it; a contract
wallet's is checked with the uncached EIP-1654 validator; a signed
`bodySha256` must be the body's, and one that signs none is refused while
`CREDITS_ADMIN_WRITES_REQUIRE_BOUND_BODY` is on, as an admin write is. A grant
writes, in one transaction, the
player's paid credit as an admin grant does (`credits.wallets`,
`credits.ledger` with its `ops.admin_audit` row, the operator as actor, and
the "A gift from {studio}" notice) and the `grant` entry naming that ledger
row, with the operator as `created_by` and the reason as `note`. Readers are
the same routes: the studio list (one aggregate of every entry grouped by
studio, and of the operators), a studio's figures, operators and history page
(newest first, by `studio_budget_entries_studio_idx`, whose
`INCLUDE (usd_cents)` also answers the balance), the day's new budget, read
under the deposits lock by `studio_budget_entries_inflow_idx`, an operator's
studios (`GET /credits/operator/studios`, by `studio_operators_address_idx`)
and one of them with its grants (`GET /credits/operator/studios/{id}`, from one
REPEATABLE READ, READ ONLY snapshot), and a player's gifts (the `gifts` block of
`GET /credits/users/{address}/credit-orders`: the wallet's ledger `grant` rows
with an admin `grant` audit row or named by a budget entry, the wallet's rows
found by `ledger_address_id_idx` and sorted by time, newest first, the total
and the page from one REPEATABLE READ, READ ONLY snapshot; a gift that is not a whole number of cents within
`Number.MAX_SAFE_INTEGER` cannot take that shape and is left out of both,
counted in a warning; a migrated Decentraland grant has neither link and is not
listed until #2473). The credits report calls a grant `studio_grant` only on
proof a studio paid for it: a budget entry that names it, or credits-server's
own record of a studio grant (an imported audit with `upstreamCreditId` and
`studioName`); a `studioName` alone, as the admin route once wrote it, stays
`grant`. Rows are few: an operator's studios,
their wallets, and a budget entry per deposit, adjustment or grant.

Locks: a change that adds budget first takes the service-wide advisory lock
(`pg_advisory_xact_lock`, the first 15 hex digits of the SHA-256 of
`studio-budget-deposits`, credits-server's), then the studio's row
(`FOR UPDATE`); any other budget change, and adding or removing an operator,
takes the studio's row alone, and so does a grant, which then takes the
player's wallet row (no path takes a wallet row before a studio row). A budget
change and a grant, the writes that judge what they read under the lock, pin
READ COMMITTED whatever the session default, so each statement after the lock
reads a snapshot taken after it was granted, and a balance, the day's total, a
grant's operators or its studio's status is never read from before the
previous holder committed: of two grants racing for the last of a budget, the
second waits for the row and sees the first's entry. Renaming, pausing and
operator changes judge nothing they read and run at the session's level.

Invariants: a studio's balance never goes below zero (checked under its row
lock before the entry is written). The new budget written in one UTC day of
the database clock, every studio together, never exceeds
`CREDITS_DAILY_STUDIO_DEPOSIT_LIMIT_CENTS`; unset or negative refuses new budget
(fail-closed), and an entry's `created_at` is the clock read under the
deposits lock, so the day it is counted in is the day the next check reads.
An idempotency key is used once per studio (`studio_budget_entries_idempotency_uidx`)
with the hash of the request it wrote: a repeat with the same request answers
that entry before any ceiling or balance check, and with another request is
refused; a grant hashes `["grant", ...]` and a budget change `["budget", ...]`,
so a key is never answered for the other kind. A grant is refused, writing
nothing, unless its operator acts for the studio when the row is locked, the
studio is `active`, the player is not one of its operators, the balance covers
it, the player carries no flag, and it gives at most
`CREDITS_STUDIO_GRANT_MAX_CENTS` (unset or negative refuses every grant,
fail-closed). A `grant` names exactly one ledger row and no other kind names one
(`studio_budget_entries_ledger_check`, `studio_budget_entries_ledger_uidx`);
the ledger row cannot be deleted under it. Entries are never updated or
deleted. Addresses are lower-cased and checked by the table; the handlers
normalise them. The bootstrap defines the tables; an existing database gains
them from the object pass, so no step exists.

## Credits alerts workload

`credits.alerts` (`schemas/60_ops.sql`) is the outbox of the conditions an
operator must hear about (`shop/src/credits/alerts.rs`), one row per
(`kind`, `dedupe_key`), written in the transaction that detects the case:
- **settlement** (`settlement.rs`, `settle_usage`):
  - `recovered_consumption`, keyed by salt: a credit used after its pledge was
    `released` or `expired`;
  - `cap_near_limit`, keyed by salt: settled consumption (the credit's
    `usage_settlements`, this one included) at 99.5% or more of
    `amount_wei`, one aggregate over `usage_settlements_authorization_idx`;
  - `unpaid_consumption`, keyed by `chain:block:log`: a used credit its wallet
    cannot cover, written in its own statement once the debit rolled back,
    so the fold's retries add nothing;
- **the expiry sweep** (`alerts::expiry_ctes`, the CTEs both the fulfilment
  tick and `expire_stale_authorizations` run):
  - `submitted_unconsumed`, keyed by salt: a pledge it expires that has a
    `submitted_tx_hash` and no `credits.usages` row (`usages_salt_idx`), unless
    another pledge of the same wallet with that hash was consumed. Only with
    the CreditUsed index configured: without it the sweep expires on the
    clock, and an unindexed use cannot be ruled out;
  - `repeated_expiry`, keyed by wallet, item and the newest attempt this sweep
    expired: three or more expired or released pledges of the wallet for one
    line item, or for the collection a line names with no item, token or name
    of its own (a publication fee), created within 30 minutes of that newest
    attempt (anchored on the attempts, since a pledge reaches the sweep only
    after its TTL and the index's lag). The read is bounded to the wallets the
    sweep expired and to pledges created 30 minutes before their earliest
    swept one, through
    `authorizations_address_status_expiry_idx`.
- **the purchase feed**, each line at the moment the money moved:
  - `pack_credited`, keyed by the purchase's order, session or intent: the
    Stripe webhook's grant, in its transaction, with the purchase's `source`;
  - `pack_reversed`, keyed by event and intent: a refund or chargeback that
    clawed credits back (with any shortfall already spent), in the webhook's
    transaction;
  - `reversal_unmatched`, keyed the same: a reversal that matched no paid
    purchase yet, recorded and applied if the purchase is credited later;
  - `purchase_settled`, keyed by salt: a credit's first use settled (not a
    replayed debit), in the settlement's transaction, with its lines from
    `authorization_lines` (the primary key's prefix).
- **the daily summary** (`daily_summary.rs`): `daily_summary`, keyed by the
  closed UTC day (`YYYY-MM-DD`). The leased `credits-daily-summary` job runs
  every five minutes where `OPS_WRITES_ENABLED` is on, and does nothing
  before `CREDITS_DAILY_SUMMARY_HOUR_UTC` (9). From that hour:
  - one `EXISTS` on `alerts_kind_dedupe_key` ends the pass once yesterday is
    queued, so a tick otherwise reads nothing;
  - otherwise it reads the day's figures on one REPEATABLE READ, READ ONLY
    snapshot with a 10-second statement timeout. The figures come from
    `purchases`, `usage_settlements` with `usages` and `authorization_lines`,
    `wallets`, `goal_grants`, `authorizations` and `payment_reversals`;
  - the day filters' time columns carry no index, so each figure scans its
    table once a day. The tables are `purchases` (a row per purchase),
    `usage_settlements` and `usages` (a row per CreditUsed log),
    `authorizations` (a row per checkout attempt), `payment_reversals` (a
    row per reversed intent) and `wallets`. New buyers aggregate every
    purchase settlement in that same single scan. A claimed goal grant's
    usage is read by salt through `usages_salt_idx`, keeping the usages of
    the grant's chain, contract, credit and wallet;
  - a pass whose reads fail is retried after 5 minutes, doubling up to an
    hour. A failure within 65 minutes of the end of the reporting day,
    judged when it failed, may get no retry before the next day: it queues
    the day with `figuresUnavailable`, so the channel shows the gap;
  - it then reads the CreditsManager's MANA balance and the MANA/USD round
    over the CreditUsed index's RPC, 10 seconds each. A failed read, or a
    round older than `MANA_PRICE_MAX_STALENESS_SECS`, is stored as
    `unavailable`, and the row is queued anyway;
  - the insert's `ON CONFLICT DO NOTHING` is the claim, so a second replica
    or a restart adds nothing, and the pass that lost reports the day as
    already queued.

  The row is rendered from its payload at delivery. The figures, and those
  credits-server reported that the node doesn't, are listed in the module's
  doc.

The writer of delivery is the leased `credits-alerts` job, every 15 seconds
where `OPS_WRITES_ENABLED` is on. It claims up to 20 due `pending` rows
(`alerts_due_idx`, `FOR UPDATE SKIP LOCKED`), tentatively incrementing
`attempts` and pushing `next_attempt_at` out by a five-minute lease. It then
posts each to `CREDITS_ALERTS_SLACK_WEBHOOK` outside any transaction. The
pass's settled purchases share messages of up to ten lines and the outcome
of the message that carried them. Other rows get one message each.
- a 2xx ends the row `sent`; no redirect is followed;
- any other answer, or no answer within 10 seconds, schedules a retry after
  30 seconds, doubling up to 30 minutes, from the time it failed, and keeps
  the reason in `last_error` (never the webhook, whose path is the
  credential). A 429 uses Slack's `Retry-After` when given, clamped to one
  second through 30 minutes, and holds the rest of the pass. Retries match
  the pending row and this pass's lease timestamp. The row Slack received
  keeps its attempt. Each unposted held row refunds the claim's increment
  in the update that schedules it or marks it failed.
- the first unposted Slack hold records its start in `last_error`. Another
  hold carries that timestamp forward, and a real post replaces the hold
  reason if it schedules a retry. A row with a legacy hold reason starts
  timing on its next hold. At 48 hours from that first recorded hold, another
  hold ends the row `failed` under the same lease check. The worker records
  `finished_at` and logs the alert at error. This path can leave a failed row
  with zero attempts and `last_error = 'Slack hold age limit reached'`.
  Starting the clock at the first hold protects a backlog after worker
  downtime and lets sustained rate limiting age out held rows.
- a row still undelivered a day after it was written, with one post already
  attempted, ends `failed`, and with no webhook a row ends `skipped`. Both
  log the alert at error, so none is dropped silently.

Delivery is at least once: a post Slack accepted whose row was not ended (a
crash, or a timeout after Slack took it) is posted again once its lease ends.

Rows are few: at most one per credit or log for the settlement kinds, one per
expired submitted credit, one per failing attempt past the threshold, and one
per pack sold, reversal and item purchase.
They are kept as the record. The bootstrap defines the table; an existing
database gains it from the object pass, so no step exists.

## Credits balance notifications

`credits.notify_balance()` and `credits.notify_balance_of_sender()`
(`schemas/60_ops.sql`) announce a wallet's address on the `credits_balance`
channel after any change to what `GET /credits/users/{address}/credits`
answers from:
- a row of `credits.wallets` inserted or updated;
- a row of `credits.authorizations` inserted or changing `status`;
- a row of `credits.wallet_flags` inserted, updated (a re-flag is the
  admin's upsert) or deleted;
- a row of `credits.goal_grants` inserted or updated (a claim);
- a row of `credits.usages` inserted, announced by its `sender`.

The reader is the balance stream (`GET /credits/users/{address}/credits/stream`,
`shop/src/credits/stream.rs`). One `LISTEN` connection per process, opened
with its first stream from a pool of its own (one connection, outside the
request pool, so it never takes a slot a request needs), wakes the streams of
the announced wallet alone; an idle connection is pinged every minute, and
connecting plus `LISTEN` must answer within 10 seconds. A connection given up
on a stall stays open until its `UNLISTEN *` cleanup ends, and closes then: a
process holds at most two listener connections, and at that cap it waits
while its streams rely on their own re-reads. Each
stream re-reads its balance when its wallet is announced, and on its own
about every minute: what only the clock changes, a credit or a pledge
expiring, reaches it that way. A read that fails is retried with backoff,
and announcements meanwhile wait for it. Each read is one REPEATABLE READ,
READ ONLY snapshot, so the spendable balance and the hold agree.

The streams' reads are bounded so they never crowd the request pool: at most
four run at once, the unprompted ones are spread by a fifth either way, a
wallet holds at most 8 streams and a process 4096 (429 past either), and
every stream ends when the node shuts down.

The cost is one `pg_notify` per affected row, inside the writing
transaction; Postgres delivers a transaction's notifications at commit, once
per distinct payload, and drops them for a rolled-back one. The payload is a
40-hex address, far below the 8000-byte limit, so it never fails a write. A
notification sent while no process listens is lost: a listener that connects
or reconnects makes every stream re-read its balance, so a stream misses no
change for longer than the reconnect. The bootstrap defines the functions and
the triggers; an existing database gains them from the object pass, so no
step exists.

## Credits purchase receipts

`credits.purchase_receipts` (`schemas/60_ops.sql`) is the outbox of the
purchase receipt email (`shop/src/credits/receipts.rs`): one row per Stripe
pack purchase, keyed by `credits.purchases.id`. The webhook's grant
(`handlers/stripe.rs`, `credit_settled`) inserts it in the transaction that
flips the purchase and moves the wallet, `ON CONFLICT DO NOTHING`, with the
address the buyer typed into Checkout when the settling session event carried
it. The leased `credits-purchase-receipts` job (with `OPS_WRITES_ENABLED`, every
`SHOP_NOTIFY_DELIVERY_INTERVAL_SECS`) claims up to 50 due rows by the partial
index on `(next_attempt_at, purchase_id) WHERE status = 'pending'`
(`FOR UPDATE SKIP LOCKED`, counting the attempt and leasing the row for five
minutes), joins each to its purchase by primary key, sends outside any
transaction, and records the outcome guarded on `status = 'pending'` and the
claimed attempt. Right before each send it reads the receipt and its purchase
again by primary key: a purchase no longer `paid` ends the row `skipped`
(the reversal cutoff), and a claim another worker took over sends nothing.
Rows are one per paid pack and never deleted, except with their purchase.

A receipt with no stored address and none on its Checkout Session at Stripe
reads `social.subscriptions` (`address`, `email`) by primary key: a shared
SQL edge into Social's table, read by SQL because Shop does not depend on the
Social crate. It writes nothing there. The shared notification path
(`shared::notifications`) does not carry the receipt: its delivery rows hang
off an inbox entry, go only to that account email under its opt-outs, and
render Social's one template. Changing those columns updates this section and
`AGENTS.md`.

Invariants: a purchase has at most one receipt (the primary key), and it
exists only if the grant committed (same transaction; the foreign key's
share lock on the purchase also waits for the grant's row lock). A row ends
`sent`, `skipped` (no sender configured, no recipient, or the purchase no
longer `paid`) or `failed` (a refusal, or five transient failures), and a
terminal row holds no address (`purchase_receipts_email_check`). An outcome
recorded for a lease another claim took over changes nothing. The bootstrap
defines the table; an existing database gains it from the object pass, so no
step exists.

## Shop broadcast control and pack admission

The operator's broadcast admission control is one `shop.relayer_control` row,
keyed by the checked `singleton = true` primary key. `enabled`,
`signer_preference` (`auto`, `oz`, `direct`) and `revision` are read together
by the relayer, broker, escrow and NAME paths on every replica.
`shop::credits::settlement::Revoker` uses its own signer independently of this
control. Reads occur at new broadcast authorization and operator status
requests; edits are low-rate operator actions. The expected relation size is
one row, with no secondary index. Production rates and latency are unmeasured.
Reads and edits have a three-second client deadline. Each transaction sets a
two-second SQL lock timeout and a 2.5-second statement timeout; these settings
end with the transaction and do not affect the next pool borrower. Missing
authority or database failure refuses new authorization.

An edit locks the row, changes only its requested field, increments its
revision and writes an `ops.admin_audit` record with domain `economy` through
`shared::audit::record` in the same transaction. Concurrent toggle and preference
edits cannot replace one another. The audit actor is the authenticated bearer
principal `token:economy-admin`; caller-supplied identity headers are ignored.
An audit insert failure aborts the transaction. An unconfirmed commit may have
taken effect: the error instructs operators to re-read `GET /v1/admin/relayer`
before retrying. The bootstrap seeds enabled and auto only when the table is
created; the additive object pass does the same for an existing database and
never resets an existing choice. No importer reads or writes this table.

The toggle and signer routes deliberately remain emergency controls with both
`DATA_WRITES_ENABLED=false` and `OPS_WRITES_ENABLED=false`. The economy admin
bearer is still required. Their control and audit writes affect every replica
sharing the database; a process must lack the economy credential to lack this
operator authority. The write gates alone do not remove it.

The successful read admits an operation; an off switch does not retract
already-authorized external calls or chain transactions. The meta-transaction
handler captures its provider once after quota reservation and uses that
choice for dispatch. A refused control read releases the reservation and
answers `not_sent`. Broker, escrow and NAME routes check enabled and retain
their required direct signer. A local meta-transaction provider requires RPC
signature verification regardless of the current control value.

`credits.packs` remains the authority for pack admission. Each new Checkout
Session, PaymentIntent or mock purchase selects its active `sku` by primary
key. The read has a three-second client deadline, a 2.5-second statement limit
and a two-second lock limit. SQL limits apply only to the read transaction,
which ends before any Stripe request and restores the connection's settings.
Unavailable authority refuses admission. That read admits the returned price,
currency and credits; later edits do not change those terms. PaymentIntent
responses include those admitted terms for clients to display before confirming
payment. Display listings retain their independent memo. Settlement reads
`credits.purchases` and checks the stored accepted amount, preserving earlier
offers after repricing or deactivation. The Stripe request and purchase
insertion order and idempotency keys stay unchanged. This adds one indexed
lookup per admission, with no additional table or index. Production admission
rates and latency are unmeasured.

## Credits publication fee workload

A creator pays a standard collection's publication fee with credits through
`POST /credits/credits/authorize-publication`
(`shop/src/credits/publication.rs`). The authorization is one row of
`credits.authorizations` with one row of `credits.authorization_lines`, written
by the reservation the purchase authorizations use (`authorize.rs`
`reserve_group`): the wallet row locked, then one statement that reads the
request's key, the wallet's live pledges and their count and inserts only when
the charge fits the balance and fewer than 10 credits are live, then the line,
in the same transaction. A wallet authorizes a publication a few times in its
life, so the workload is the purchase authorizations' at a far lower rate and
uses their indexes: the unique `idempotency_key`, and `(address, status,
expires_at)` for the live pledges.

The line is `sale_kind = 'publication_fee'`, `asset_kind = 'collection'`,
`asset_chain_id` the credits chain, `asset_contract` and `contract_address`
the address the collection deploys at, the fee as quoted and the charge
rounded up to whole credits. The authorization's `request_digest` is the hash
the co-signature of the `createCollection` call covers (the sender, the
chain, the manager and the call), and its key is derived from the signer, that
hash and the signed request's timestamp, so the same signed request finds its
row and answers the same credit.

One draft holds one pledge. Under the same wallet lock, before that insert,
the reservation first reads the live `authorized` pledge of this request's own
`idempotency_key` (the unique index) and answers it untouched, so the same
signed request arriving again never moves a binding. Failing that, it reads
the wallet's live `authorized` pledge whose line names
`publication_fee` on this collection (`(address, status, expires_at)`, then
its lines by `authorization_id`), taking it `FOR UPDATE`. A pledge that still
holds this request's `usd_cents`, whose `amount_wei` is at least the MANA
this publication settles, and that expires after the call it would co-sign
is answered again at its own `amount_wei`, so a MANA rate that moved between
the two requests neither re-prices the fee nor asks the wallet for more than
it already holds. A rate that moved far enough for the pledge to carry less
than the call pulls fails that comparison, so the relay never sends a credit
the chain would reject. Its `request_digest` is then set to this call's hash:
the second writer of that column, and the only one that writes it outside the
insert. Only a request with no pledge of its own reaches that rebinding, so a
late duplicate cannot send the relay back to the call it carries. A pledge
whose `submitted_tx_hash` is set is left exactly as it is, neither rebound
nor given up: the request is refused instead, so one draft never holds a
second credit while the first can still be spent. One that no longer fits is
`retired` there and a fresh pledge reserved; the retired row stays in the
hold (`SUM(usd_cents)` over `authorized` and `retired`) until the sweep reads
its expiry, because its credit can still be spent on chain until then. Two
first requests for one draft therefore reserve once, and a request whose own
row was bound to a later call is answered from that pledge rather than
refused.

The relay reads the row by primary key before it relays a `useCredits` whose
call is `createCollection` (`publication::guard_relayed`): one `EXISTS` over
the authorization by `id` and its line by `(authorization_id, position)`'s
leading column. It writes nothing.

Invariants: a publication authorization has exactly one line and that line's
kind is `publication_fee`; no other flow writes that kind. The row is written
only after every refusal (the builder's publisher grant and fee, the issuance
gate, the balance and the live bound) and before either signature. It settles
when the CreditUsed index reads the credit's use, expires or is released by
the sweep, and is listed in the wallet's purchases, as any authorization.
Step `0099_credits_publication_fee_line` widens the two `CHECK`s of an applied
database; it changes no row.

## Credits checkout and broker claim edges

A credits checkout line buys through the shop broker under the claim key
`checkout:{checkout_id}:{outbox_id}` in `shop.broker_purchases`. Two SQL edges
cross the areas. The broker claim (`shop/src/checkout/claims.rs`,
`claim_broker_purchase`) reads `credits.checkouts` by the id in such a key,
`FOR SHARE`, and neither inserts nor re-arms the claim while that checkout is
`reversing`, `reversed` or `failed`; `checkout_frozen` reads the same predicate
to answer a refused request. Credits writes `shop.broker_purchases` through
`claims::fence_unrecorded`, called by compensation (`credits/fulfillment.rs`)
and, in its closing transaction, by the manual refund
(`credits/checkout.rs`): it marks the frozen checkout's unconfirmed lines'
`pending` write-ahead claims with no `tx_hash` as `error`.

Invariants: once a checkout is frozen, no line of it gains a recorded buy. The
freeze is a row update of the checkout, which conflicts with the claim's
`FOR SHARE` read: a claim that commits first is fenced, one that waits reads
the frozen status and is refused, and the claimant's record (fenced on
`pending` and its claim time) matches no fenced row. The fence covers only
claims with no transaction recorded: a buy already recorded (`sent`, `bought`,
`forwarding`) still settles and may deliver. Compensation holds such a line
out of its refund; the manual refund pays the amount the operator gives. The
manual refund locks the wallet, then the checkout (`FOR UPDATE`, refusing
unless it is still `fulfilling` or `fulfilled`, so it never refunds a checkout
compensation is reversing), then the claims; a transaction that locks a
checkout and a claim takes the checkout first, so the edges add no lock
cycle. Changing the
key format, the frozen statuses or either statement updates this section.

## Relayer nonce lock

Every Shop direct signer (`shop/src/evm/signer.rs`: the relay and broker signer,
the NAMEs signer and the credits revoker) allocates a nonce under
`pg_advisory_xact_lock(hashtextextended('relayer-nonce:<chain id>:<lowercase
address>', 0))`. The lock is held in a transaction of its own, on one connection
of the shared pool, from the `pending` nonce read through signing, the caller's
`record` step and `eth_sendRawTransaction`. The transaction touches no rows and
sets `idle_in_transaction_session_timeout` to 5 minutes, above the critical
section's worst case. See the
[ADR](docs/adr/2026-12-01-relayer-nonce-lock.md).

The re-send of a recorded transaction (`rebroadcast`) takes the same lock
around its send. Under the lock it does not send the recorded bytes when the
`pending` count has passed their nonce and the node does not know them.

Workload: one lock transaction per relayed, signed or re-sent transaction. Each
signer has at most one transaction open or waiting per process, because the
signer's process mutex is taken first. Invariant: processes that share a key and
read one consistent RPC endpoint never sign two transactions with one nonce on
one chain, and never re-send a recorded transaction beside another one at its
nonce. No nonce is stored, so the invariant holds only while the node's
`pending` count includes every transaction it has accepted. A load-balanced
endpoint whose backends lag one another can still return a stale count. A
stored last nonce, used as `max(pending, last + 1)`, would remove that
dependency. The `record` step of any `send_direct_call_recorded` caller runs
under the lock and writes its claim row through the pool, on a second
connection. It must wait on no other send of the same signer, so it cannot
deadlock against the lock. Changing the key text, what the lock covers or its
timeout updates this section and the ADR.

## Daily MANA/USD closes

Shop stores one row per UTC day from July 8, 2021 in `shop.mana_usd_daily`.
The writer uses each UTC day's last Polygon MANA/USD observation, with one
finalized block hash per pass. Phase selection follows marketplace-server at
`9c3683cb`, using the latest phase with a first round by that day's close. A phase can
start producing rounds before the proxy switches to it. Each recorded observation keeps its
phase-aware round ID and exact decimal rate. The day stores a null rate when
its last observation is non-positive or the oracle made no observation
during that UTC day. A round that repeats an older round's answer counts as
unpriced.

The mainnet sales index process runs one leased writer. Each pass reads at most
fourteen consecutive days and commits each completed day. A failed read
resumes at the first unrecorded day. Once caught up, the job adds one row a day.

The rate endpoint scans the date key over at most fifteen years (approximately
5,500 rows) and returns only priced days, matching the legacy response. Seller
summaries join the days of their sales by the same key. They sum gross MANA at
historical rates, round to six decimal places, and count sales with no rate.
`royaltiesWei` totals settled royalty legs on resales by other sellers. It
returns null when creator attribution or a required payment split lacks
proof. Ethereum v1 attribution reads the item and collection fields saved by
their respective last completed Ethereum mirror passes. The database refreshes
each small attribution table with the pass marker in one transaction, keeping
proven values available during a new catalogue sweep. The first completed pass
after the schema object pass installs these tables seeds each copy. The
resale count and volume describe sales attributed to the creator, including
their own. The sales publication and all these inputs are read in the same
transaction.

## Marketplace accounts selected by wallet

A page can request up to 50 wallets across the configured networks. Each wallet qualifies through its published economic activity, through either side of a non-mint transfer, as the recipient of a mint transfer, or as the recipient of a v1 Issue or NAME registration. The event lookup uses the requested network and address and stops at the published block. The receipt index contains only the two receipt kinds. Transfers use the existing sender and recipient indexes.

Building `nft_event_receipt_to_idx` on 5,503,872 rows of `shop.nft_event` (10,000 receipts) took 6.79 s on the fixture. The index occupied 872 KiB. PostgreSQL held a table `ShareLock`, and a concurrent request for the writer's `RowExclusiveLock` waited 6.62 s. The schema migration retains its locks until commit. See [the wallet read and write measurements](METRICS.md#marketplace-account-inventory-by-wallet).

On a large or busy table, run this statement in autocommit before deploying.

```sql
CREATE INDEX CONCURRENTLY nft_event_receipt_to_idx
    ON shop.nft_event (network, to_address, block_number)
    WHERE kind IN ('issue_v1', 'name_registered');
```

Before deploying, confirm that the following query returns one row with `indisvalid` true and the keys and predicate shown above. The object pass checks the schema-qualified index name, so it skips the prebuilt index. An interrupted concurrent build can leave an invalid index with that name.

```sql
SELECT indisvalid, pg_get_indexdef(indexrelid)
FROM pg_index
WHERE indexrelid = to_regclass('shop.nft_event_receipt_to_idx');
```

## Shop open-trades reads that name a contract

Workload: the item page's listing read and the checkout's store-mint and
coupon reads (`/v3/catalog/unified?contractAddress=&itemId=`), and
`/v3/catalog/shop?contractAddress=`, run on each item view and each purchase
confirmation. Each read builds the `unified_trades` CTE
(`catalog::unified_trades_cte_of`). When two UNION branches reference it
(`/v3/catalog/unified` without `source`), PostgreSQL materializes it before
the branches filter by contract; with one reference (`/v3/catalog/shop`,
`source=native`, `source=legacy`) it inlines the CTE. Materialized without a
scope, the CTE reads every open trade.

When a read names contracts (`contractAddress`, or the contracts of its
`items` selection: `shop_queries::named_contracts`; the item read by ids:
`shop_queries::id_contracts`), the CTE reads only the trades whose sent asset
is from those contracts. The partial index
`idx_trade_assets_sent_contract` on `shop.trade_assets (contract_address)
WHERE direction = 'sent'` finds them.

Invariants:

- The scope keeps every row the read returns. Each branch still applies its
  own contract and item filters. A trade row it keeps joins `shop.items` on
  `contract_address = contract_address_sent`, so its sent contract is one of
  the named contracts in lowercase. The rows are equal to the unscoped read's
  rows for that contract (the `market_tests` test
  `a_read_naming_a_contract_keeps_the_rows_of_the_whole_read`).
- Reads that name no contract (the feeds, related items, legacy and
  importable listings) keep the unscoped CTE.
- A listing needs a published open verdict from a marketplace the trade
  events index watches on its chain. An event in
  `shop.trade_event` past that publication withholds the matching order,
  signer's orders at that venue, or venue's orders, according to the event. A trade also needs its own folded verdict, and
  a V3 verdict needs a verified cancellation digest. An item order's
  creator and minter evidence must match its chain. Testnet rows must
  also be verified.
- An NFT listing sends one ERC-721 held by its signer in the published
  `shop.nft` or LAND/Estate rights fold. A same-token transfer past the
  ownership publication withholds it. The NFT leg also checks the tracked
  contract's outstanding backfill and refold. A testnet NFT collection
  also needs a verified catalogue row on its chain and a recorded watch.
  These reads use the same
  snapshot as their listing rows and totals. Listing-bearing catalog pages
  and price histograms recompute their rows on each request so a catalogue
  refresh is unnecessary for a cancellation or change of owner to take effect.
- Write cost: each sent asset that the trades mirror or a local signed trade
  inserts adds one index entry. Received assets are not in the index.

The grouped unified first page and the trending candidate query were
measured with PostgreSQL 17, 20,000 items, 10,000 trades across ten contracts
and 100,000 NFT transfers. The test used the routes' SQL, with the base
branch's shared trade CTE for the before measurement. For three
warm executions, the median for the unified 12-item first page was
1.32 s before and 1.17 s with the eligibility checks. The median for the
trending candidate read across five contracts was 213 ms before and
555 ms with the checks. These are database statement times, including
the unified total and excluding the trending sales fetch and HTTP work.

The object pass builds `idx_trade_assets_sent_contract` in the migrate
transaction, not concurrently, so the trades mirror's writes to
`shop.trade_assets` wait for the build. To build it outside that window, run
beforehand, with the same definition as `schemas/30_shop.sql`:

```sql
CREATE INDEX CONCURRENTLY idx_trade_assets_sent_contract
    ON shop.trade_assets (contract_address) WHERE direction = 'sent';
```

The object pass creates only objects the database lacks, so it then skips the
index. A failed concurrent build leaves an invalid index of that name: drop it
before retrying.

The item reads keep each network's item apart, because the two networks'
contracts can share an address. The reads are `/v3/catalog/unified?groupBy=item`,
`/v3/catalog/related`, the trending rail and the suggested rail's rows:
- **Representative and count:** the item core
  (`shop_queries::item_unified_core`) picks one listing and counts listings per
  network, contract and item. A listing on one network never stands in for, or
  counts toward, the other's item.
- **Related:** `/v3/catalog/related` reads its anchor on `network` (`ETHEREUM`
  or `MATIC`) when the request names one, and otherwise Polygon's item first.
  It leaves out only the anchor's own network's item, under its canonical
  item ID (`00` is item `0`).
- **Suggested:** the personal rows of `/v3/catalog/suggested` keep each profile
  entry's network.
  - Held items carry theirs, and so do `collections-v2` URNs in `equipped`,
    `seeds` and `exclude`.
  - A bare `contract-itemId` (a favourite, a seed) names none, and resolves to
    Polygon's item first.
  - Neighbours, the held-item exclusion and the rows' hydration are keyed by
    network.
  - A bare `exclude` id leaves out both networks' items.
  - The profile is seeded by the wallet's 200 most recent holdings, but no
    item the wallet holds is recommended. The neighbour query leaves out all
    of the wallet's holdings, on the same snapshot and before its limit
    (`neighbours::weighted_neighbours_of`).
  - Equal scores keep the order of the `contract-itemId` ids, then the
    network.

Grouping by the network adds a leading sort key and nothing else. On the
production-shaped catalogue fixture, the unified and related plans kept their
nodes, sort methods and memory.

## Camera reel World gallery lookup

World gallery requests resolve a name to scene IDs before reading public photos.
On a cache miss, Camera Reel reads enabled scene rows from
`explore.place_indexed` and active `explore.world_scene_place` identities joined
to their exact `(world_name, entity_id)` deployment in `worlds.world_scenes`
and their parent in `worlds.worlds`. A known identity takes precedence over a
catalogue row bearing its UUID, including a retired identity. Eligible identities
also resolve to their original catalogue IDs in the requested World, preserving
uppercase and `urn:uuid:` spellings for photos whose `place_id` retains them.
An alias cannot bypass the identity's eligibility checks. The World-name
aggregate is not a scene. Listing visibility does not control photo eligibility.
Canonical scene resolution excludes blocked Worlds and disabled scenes or
parents through `explore.place_moderation` and catalogue state.

These are read-only shared SQL edges through the existing pool. The active
identity index's World-name prefix, deployment key and moderation primary keys
serve the lookup; no extra projection or index is maintained. The result is a
sorted, deduplicated ID list held under the configured cache capacity and TTL,
so changes to scene eligibility may remain cached until expiry. GET and batch
POST use the same resolver; photo privacy, review and deletion filters apply
after resolution. Production lookup rates and latency have not been measured.

## Wallet rental reads

`GET /v1/rentals/{address}` reads `shop.chain_cursor` and
`shop.rental_event` in one statement snapshot. A single lookup returns
both wallet roles. The two partial participant indexes find the
wallet's historical assets in the requested venue, and the existing asset
index finds each candidate's latest rent or claim and the current period's
rent events. Each result contains one row per asset and role. There is no new
projection table or response cache. Production lookup rates and latency
have not been measured.

The missing-objects step of `schema migrate` builds
`rental_event_lessor_idx` and `rental_event_tenant_idx` non-concurrently.
It holds a SHARE lock on `shop.rental_event` until the migration commits,
so chain index writes wait. To keep writes moving during an index build on
a large history, prebuild both indexes with `CREATE INDEX CONCURRENTLY`
using the definitions in `schemas/30_shop.sql`.

The read stops at the published block. A stale or unpublished cursor
returns 503. The latest rent or claim is evaluated before checking the
current participants. A rent stays in the lessor's list until claim and
in the tenant's list until expiry. Extensions add to the end of the original
period, as the Rentals contract does. The route returns the operator on the
latest rent event. Mainnet and Sepolia use separate
`(network, block_number, log_index)` event keys and separate cursors under the
Ethereum supervisor. Only the mainnet index updates listing statuses and
supplies rental notifications.

The index worker uses the `TRADE_RPC_URLS` entry for chain 11155111 or
`ETH_RPC_URL` with `ETH_NETWORK=sepolia`. Check the selected chain's
`ready` field at `GET /signatures-api/v1/rentals-index` before routing
clients to the wallet rental endpoint.

## Rental listing status workload

`signatures.rentals.status` (`schemas/32_signatures.sql`) has three writers.
The `rentals` index fold (`shop/src/rentals/index.rs`, run by `catalyst index`
after each pass over `shop.rental_event`) moves listings to `executed`,
`claimed`, `cancelled` with `cancel_reason = 'nonce'`, or back to `open` on a
rebuild. The leased `rental-listing-status` job (`shop/src/rentals/status.rs`,
every minute on the fleet-jobs process) cancels open listings for three
reasons. It writes `expired` when `expiration` is past the bound clock. It
writes `transferred` when the land-authz index shows that the owner has
changed since the listing was created. It writes `dissolved` for an estate
without parcels once the index head is newer than the listing. The index
reads run only on a published land-authz snapshot. The refresh route
(`PATCH /v1/rentals-listings/{id}`) applies the fold and the same cancellation
rules to one listing. A third-party transfer must postdate listing creation.
Dissolution requires a membership observation after listing creation whose
block is at least the stored membership block. The refresh also compares the
metadata source block before using the asset to close a listing or update
its metadata.

Create and refresh bind the asset read to the signed or stored listing chain.
On a node walking its configured catalogue pair, they read the NFT index
publication and LAND rights in one database snapshot.
Incomplete mint or transfer times, an unavailable publication, or a document
beyond the LAND fold returns the unavailable envelope. A transfer beyond the
NFT publication also waits for metadata to catch up. The NFT publication identifies the served Ethereum chain. The walker uses published LAND to
authorize the direct owner and returns 401 when a third party owns the token.
It checks the observed LAND revision in the insertion transaction. During a
Rentals outage an existing open listing still returns 409. A listing by a lessor whose asset is in Rentals
custody requires a published Rentals cursor and a rent at or after the LAND
transfer into custody. PATCH rechecks a current custody observation when a
later Rentals publication names the lessor, even if its first refresh already
saved the transfer time. The status job reads the Rentals publication and
the rent in its LAND snapshot. A dissolution write locks the asset and
rechecks its membership version before closing the listing. The periodic job can
establish a third-party transfer or dissolution from published LAND alone.
Only a transfer verdict based on venue custody requires the Rentals publication.
Writes hold shared locks on the observed cursor rows until commit, so a concurrent
rewind or ordinary cursor update waits for the write transaction.

Nodes that do not walk the NFT index read listing assets
from the configured marketplace subgraph. The subgraph reports transfer time
in seconds and the block number and time of its estate membership snapshot. A missing or
unavailable subgraph returns the marketplace-subgraph unavailable envelope.
A walking node always uses its local publications. Each indexed asset lookup
reads the LAND and NFT publications in a single snapshot, probes the token,
its document and its first and latest transfers, and reads parcel proximity.
For an estate it also scans its member parcels to compute size and proximity.

Workload: mainnet holds thousands of listings, of which hundreds are open
(an estimate, not a measurement). Each pass does the following:

- One `UPDATE` over the open rows. The partial `rentals_open_asset_key`
  enumerates them, so no new index is needed.
- One snapshot select over the open rows of the LAND and Estate registries,
  with one primary-key probe into `land_authz.token_right` per row, one
  `authz_event_ownership_idx` probe for the latest transfer, one
  `estate_land_estate_idx` probe per estate and, while the chain-matched
  Rentals index is published, one `rental_event_asset_idx` probe for the
  asset's latest rent.
- One batched `UPDATE` by id, guarded by `status = 'open'`.

Invariants:

- `cancel_reason` is NULL unless the status is `cancelled` (a row `CHECK`).
- Step `0067_rental_asset_membership_block` adds the metadata source block
  and published LAND membership block. Existing rows, parcels, and imported
  metadata start at zero; the next indexed fill records the versions. Create
  and refresh compare both block versions independently of the legacy
  `nft_updated_at` timestamp, so a current indexed snapshot replaces
  preexisting subgraph-era metadata even when its event timestamp is older.
  `nft_updated_at` remains the greatest observed timestamp. Equal block
  evidence can refresh the row.
- The routes never move `rental_assets.nft_updated_at` backwards. Metadata
  details are guarded by `metadata_block` and `membership_block`, not by that
  legacy timestamp; an older published source version replaces no details,
  while the next current snapshot can replace imported or subgraph-era values.
  Create still creates the listing when its source version is older, and its
  upsert keeps the stored metadata. The refresh route skips an older source
  version. A reader that answers from an older block and then a less old one
  cannot pass the newer-row test. The signatures-server import resets both
  block versions to zero.
- A cancellation with no recorded cause keeps NULL. Rows imported from
  signatures-server, which records no cause, are of this kind.
- A reopening never makes a second open listing of an asset
  (`rentals_open_asset_key`). The fold writes reopenings after its other
  verdicts, reopens only the newest listing of an asset, and only while no
  other listing of that asset is open. A blocked listing keeps its stored
  status and reason.
- The fold reopens a cancelled listing only when its reason is `nonce` and
  its `expiration` is not before the fold's clock, the job's expiry test. An
  expired one keeps `cancelled` with `nonce`, and the asset's newest
  unexpired nonce cancellation reopens in its place. Any
  reason gives way to a rent of the listing: an incremental fold also
  revisits a cancelled listing whose own `rented` log is past its block. The
  fold reads the distinct signatures of the venue's `rented` rows past that
  block once and joins the venue's listings to them. On the measured data
  both custom and generic plans chose a hash join, so the leg cost one read
  of the range's rents plus one pass over the venue's listings, which the
  fold already scans, with no event lookup per cancelled listing. A set
  larger than the session's hash memory spilled to disk in batches and
  stayed linear. No test pins that plan; a statistics or planner change
  can choose another join. A rebuild and the refresh route never read that set. The refresh
  route, which folds one listing over every block, makes one
  `rental_event_signature_idx` probe for that listing's signature instead.
- The fold's `cancelled` verdict never rewrites a listing that is already
  cancelled. The fold reads its verdicts before it writes them, so a listing
  the job cancelled in between keeps the job's reason and stays closed on a
  rebuild. An `executed` or `claimed` verdict still applies.
- A cancellation that is not a nonce move is never undone, so an unknown never
  cancels. No published index, no indexed token, or an indexed transfer older
  than the listing all leave the listing open.
- For a token owned by the served chain’s Rentals contract, a published rent at or
  after the latest transfer into the venue identifies its lessor. Once the
  Rentals cursor covers that transfer, an absent or older rent establishes
  that nobody holds custody. Create returns 401 and a later transfer closes
  an open listing as `transferred`. While the cursor trails the arrival,
  create returns the `rentals-index` unavailable response and status leaves
  the listing open. On a Sepolia walker the ownership, venue, event network
  and published Rentals cursor all belong to chain 11155111. A graph-only
  Sepolia node leaves venue custody unknown.
- The signatures-server import keeps a node reason only while upstream also
  says `cancelled`, and clears it otherwise. It skips an upstream row older
  than the stored one, except that an upstream `executed` or `claimed`
  replaces a `cancelled` row of any age; the row then takes the upstream
  `updated_at`, which can be older than the cancellation's. Its load SQL is
  `tooling/migration/sources/signatures-server/rentals.load.sql`.

Step `0056_signatures_rental_cancel_reason` adds the nullable column and its
two checks without a rewrite.

## Camera reel photo events workload

`camera_reel.photo_events` (`schemas/50_create.sql`) is the append-only outbox
of the photo events camera-reel-service published to SNS: `photo-taken`, one
row per finalised upload, written in the transaction that sets
`camera_reel.images.ranking_published` (public and private photos alike), and
`photo-privacy-changed`, one row per visibility change, written in the
statement that changes it. `payload` is the upstream body `{type: "camera",
subType, key, timestamp, metadata}`. Writes follow the upload rate.

The Credits photo-goal worker reads committed `photo-taken` rows lacking a
receipt in `credits.photo_goal_receipts`. Receipt and effects commit together;
the outbox holds no consumer state. This anti-join also sees transactions
that commit after a higher event ID has already been processed. A sequence
ID alone is not a safe consumer watermark. The community photo counts are
applied directly in the upload's finalising transaction and do not read the
outbox.

Invariants: rows are never updated; the leased
`camera-photo-events-retention` job deletes rows older than 30 days, 1000 per
statement by `created_at` (its index), at most 100 statements an hourly pass,
so the table holds about 30 days of events and a consumer further behind
misses events. `user_address` is the photo's owner, lowercase. The bootstrap
defines the table; an existing database gains it from the object pass, so no
step exists.

## Seasonal goal rewards workload

`shop::credits::goals` reads Camera photo facts and Social subscription facts
using the existing database pool. `credits.seasons` and `credits.season_goals`
hold season windows, MANA limits and assignments for `take-photo`, `log-in`,
`visit-location` and `visit-event-and-stay`. These tables have no active
monetary seed. `credits.program_opt_outs` records enrollment
withdrawal separately from the paid wallet's identity.

The worker writes one durable `credits.photo_goal_receipts` row per processed
photo, including terminal ineligibility decisions. Eligible photos update
`credits.goal_progress`, keyed by wallet, season, week and goal. Completion
creates one `credits.goal_grants` row with immutable signature terms and one
keyed Social notification with its delivery records. All four effects share
one transaction. A failed signature or notification rolls back progress and
the receipt so the event can be retried. No network call runs inside this
transaction. Per-wallet advisory locks serialize progress and enrollment;
claim serialization enforces the weekly and season limits.

MANA amounts use integer wei in `numeric(78,0)` and exact integer arithmetic.
The signed grant binds wallet, chain, manager, amount, expiry and salt.
`credits.usages` supplies consumption by the same chain, manager and credit
hash. Goal grants never credit or settle the paid USD ledger. Wallet-scoped
reads use the progress and grant primary-key prefixes. The partial receipt
index on `(address, season_id, week_id, ordinal)` for counted photos serves
the ordered `photosTaken` lookup; the pending-photo query uses the unique
receipt identity. `METRICS.md` records the synthetic access-path measurement.
Production volume and latency remain unmeasured.

The `credits-reminders` job reads progress rows of the current week and grants
for its weekly reminders by the progress and grant primary keys. Its usage
reminders read claimed grants expiring within seven days or one day through
the partial index on `credits.goal_grants (expires_at) WHERE claimed_at IS NOT
NULL`, which the object pass creates on existing databases. Notifications are
keyed per wallet, season and week, so a rerun inserts nothing.

The worker runs through the existing leased job registry under the Ops write
gate. Receipts survive photo deletion and event retention; changing visibility
does not undo a reward. The Camera event retention window still bounds crash
recovery: a worker more than 30 days behind cannot recover deleted facts.
These new relations are created by the schema object pass on existing
databases, without resetting wallet, photo or notification data.

Credits keeps its own in-memory feature-flag snapshots, fetched with the
configured Credits audience outside SQL transactions. Social's persisted
`dapps` answer and Explorer's site answer cannot authorize these rewards.
Local flag overrides remain in `explore_api.feature_flags_local`; missing
remote policy is retryable rather than a completed photo decision.

`credits.captcha_attempts` holds a wallet's failure count and most recent
failure time. Three failures block claims for 24 hours from the last failure;
a successful solve clears the row. The existing `credits.captcha_challenges`
table records `generated_at` for the minimum solve-time check and keeps a
two-hour challenge lifetime. Both challenge and failure updates take the
same wallet lock. The additive `0043_credits_captcha_generated_at` step
preserves existing challenges and establishes their solve-time baseline.

### Room-driven goals

On an Ops-writing node, the verified LiveKit join and leave facts for an
enrolled wallet go to `credits.goal_room_events` before webhook
acknowledgement. The event ID deduplicates redelivery. A leased worker reads
up to 100 pending facts and up to 100 due timers per pass. An indexed
30-day retention sweep removes old room facts in bounded batches. Goal
progress, fact acknowledgement, signed grants and completion notices
commit together under the same wallet lock used by opt-out and claims.

`credits.goal_login_days` deduplicates login by UTC date, wallet, season and
week. Enrollment commits the date as pending with the signed enrollment.
Processing it separately lets flags or signing recover without rejecting
enrollment. A new login step and its grant and notice clear the pending date
in one transaction. The room worker retries up to 100 pending dates per
pass through the partial pending index. Reads include the counted dates
from the same read-only snapshot as progress and balance. A join in the
scheduled world completes that week's location goal.
Room joins pin the approved Explore event occurrence against the canonical
world or the parcel set of the verified scene deployment. A mirrored event
must have been observed in a complete scan from the configured source that
started at or after the join. A missing deployment or an uncovered mirror
keeps event resolution pending while other goals can advance. A matching
leave or a fresh, complete LiveKit roster for the exact participant session
supplies the time within the pinned occurrence and assignment window. The
worker unions overlapping intervals for each event and completes one step
per distinct event with five minutes of confirmed time. It awards room goals
while the corresponding season and week are still claimable.
`credits.goal_event_visits` holds those intervals and the pending timers
across restarts. The due index contains only visits awaiting a timer check.

Step `0079_credits_seasonal_visit_goals` widens the existing season-goal
constraint. The object pass creates the room facts, login days and visit tables.
`METRICS.md` records the synthetic queue and timer read measurements.

## Camera reel import workload

`catalyst camera-reel import` (`camera_reel::import`) copies
camera-reel-service's `images` table into `camera_reel.images`. Inputs: the
source table read in pages of `--batch` rows (default 500) by its
`(created_at, id)` keyset, and two bucket objects per new photo, fetched at
most `--concurrency` (default 8) at once. The source has no index on that
order, so each page sorts the table's matching rows; this is a cost on the old
database during the copy window, unmeasured. Per page, one primary-key read
of the local rows (`id = ANY`) decides what is new; a photo already here is
not fetched again. Writes: per new photo, its blobs in the store, then one
transaction inserting the `images` row and its `camera_reel.imported_images`
row; per changed imported photo, one `UPDATE` of `is_public` and `metadata`
guarded by `review_status = 'ok'` and the provenance row. No
`photo_events` row is written and `ranking_published` is true, so the
community photo counts and the ranking repair never see an imported photo.

`camera_reel.imported_images` is the import's provenance: which local photos
the source may change or `--prune` may delete. The `tooling/migration`
camera-reel step writes it too, for each row it tracks in
`dcl_migration.camera_reel_image_loaded`, in the batch that loads the row. It is a separate relation and
not a column of `images`: it is a fact about the copy, read only by the
import by primary key, and the gallery rows stay as they are. Its foreign key
cascades from `images` (same schema, same lifecycle), so a delete of the
photo removes it. `--prune` collects the ids of one complete pass in memory
(16 bytes each) and deletes each imported row the pass did not read through
the owner-delete statement, which records the blobs in `withheld_blobs`. A
running `serve` loads that relation at boot, so a pruned photo's bytes are
withheld on `/contents/{hash}` after its next start; its reel route answers
404 within the servable memo's minute. The bootstrap defines the table; an
existing database gains it from the object pass, so no step exists.

## Profile snapshot repair workload

A profile may name avatar renders in `metadata.avatars[].avatar.snapshots`
that its `content[]` omits. Sync fetches them when a source has them and writes
a `content.content_files` row for each stored one (`{name}.png`, the reference
catalyst's key, for the names `face`, `face128`, `face256` and `body` only) in
the flush that writes the deployment; once that row commits, the blob
collector and the history prune keep the render. A render no source served
leaves no row, whether every source answered 404 or one failed (an error
status, a timeout), until a later version of the profile or the repair below
fetches it; with a single `SYNC_SOURCE`, one failed request is enough. Once
the entity is verified and holds its flush-backlog slot, each stored render
has its modified time set to now and is buffered with it, so the collector's
age floor covers it until that flush commits. A render the process may not
touch (a blob another uid owns) gets no row, with a `warn`. The history prune
has no age floor and the flush takes no store lock, so a render named only by
a pruned earlier version can be unlinked between the touch and the commit,
as a `content[]` file can, and the row then names a missing blob.

Any signed profile can name any stored hash among its snapshots, and the row
it gets keeps that blob from the collector while the profile is active, as the
reference catalyst's content-files fixer does. At most four rows per profile
come from snapshots, and the denylist still decides what is served.

`catalyst content repair-profile-snapshots` (`content::profile_snapshots::repair`)
adds those rows to profiles stored without them. Inputs: active profiles
(`entity_type = 'profile' AND deleter_deployment IS NULL`) read by `id` keyset
in pages of `--batch` (default 500), and their `content_files` rows by
`deployment = ANY` (served by the `(deployment, key)` unique index). No index
covers `(entity_type, id)` and no partial index holds the active profiles, so a
page either walks the primary key from the last `id`, reading every deployment
of every type, superseded ones included, until it has `--batch` active
profiles, or reads all profiles through `deployments_entity_type_index` and
sorts them. With the first plan a whole pass reads every row of
`content.deployments` once; the plan the server picks and the pass's duration
on a production-sized table are unmeasured. Per page, the renders the store
lacks are fetched from `SYNC_SOURCE`, at most 8 at once and within 64 MiB of
decoded bodies (a larger body downloads alone). Writes: per page, one
transaction that takes the store's shared lock, re-checks the blobs and
row-locks the page's deployments that are still active (`FOR KEY SHARE`, so a
concurrent history prune skips them or has already deleted them) and inserts
a row for each stored render of those, with `ON CONFLICT (deployment, key) DO
NOTHING`. A pass can be repeated
or interrupted; a render no source served is tried again on the next pass, and
a store fault ends the pass with an error.

## Badges catalog and progress workload

The catalog (`social.badge_definitions`, `badge_tiers`, `presence_badges`;
`schemas/40_social.sql`) is reference data: upstream's 34 badges and 84 tiers,
seeded by the bootstrap, a few dozen rows that change through the admin catalog
routes (below) or the TS database import. Every read route reads the published
rows in `created_at, id` order per request, as upstream does: one statement of
about 0.3 ms and 30 KB, so an import or a catalog edit shows at once
(`social/src/badges/store.rs`). Per
wallet, `user_badge_progress` holds one row per badge touched (its
`steps_done` plus upstream's `progress` document verbatim: the evaluators'
dedup and resume state, a few KB at most) and `user_achieved_tiers` one row per
earned tier; reads load both for one address in one statement.

Writers of progress go through `badges::progress::apply_progress` in their own
transaction: the badge row `FOR SHARE` only when published and not archived
(upstream's awardable rule, `published_at IS NOT NULL AND archived_at IS
NULL`), a transaction advisory lock per (address, badge) that also serializes
the console revoke, then the document, the counter, the newly reached tiers,
completion and, unless suppressed, one idempotent `badge_granted` notification
per new tier. The console grant raises the steps to the requested tier's
target through it. The backfill (`POST /badges/badges/{id}/backfill`,
`social/src/badges/backfill.rs`) runs one such transaction per wallet (a
statement error fails that wallet; a lost connection fails it and reports
every later wallet as not attempted, at once): it
takes the same badge lock and advisory lock first, merges upstream's way over
the progress it reads under them, writes through `apply_progress` without
notifications, then sets the merger's instants on the earned tiers and the
completion.

Invariants: `steps_done` equals the document's `steps`; earned tiers and
completion are never taken back by a write (only the console revoke deletes
them); a tiered badge completes at its last tier, a single badge at
`criteria_steps`; an archived badge stays listed and kept by its earners and is
never awarded; an unpublished one is invisible. A database stamped before step
`0037_social_badges_catalog_parity` keeps its four placeholder rows: the step
gives `open_for_business` and `emotionista` upstream's content and leaves
`decentraland_citizen` and `walkabout` unpublished. It also fits the old
progress rows to the new targets: a tiered row keeps completion only when the
wallet holds the last tier and its steps stop at its highest held tier's
target (no unearned tier on the next write), and a completed single badge
reads its target as reached. The rest of upstream's
catalog reaches it through the TS database import.

### Historical holdings

The four bearer-authenticated historical holdings lookups accept up to
10,000 wallet or asset keys and return up to 1,000 results, ordered by their
legacy string IDs. The NFT contract filter accepts up to 100 addresses. Two reads can run per process. Each uses one repeatable-read
snapshot with a 10-second SQL statement timeout. NFT and rental lookups derive
candidate assets from events naming the requested addresses, then find the
last event of each asset at the requested block before checking ownership.
Estate sizes sum the bounded add and remove events. Parcel lists resolve the
latest membership of just the parcels once held by the requested estates.

The local Ethereum NFT, LAND authorization, Ethereum rental and Polygon
registry publications bound the corresponding histories, independent of
how far the next walk has advanced. NFT reads also require the catalogue
projection or a completed, block-pinned mirror pass that covers the requested
block. When a mirror publishes below the NFT walk, the marketplace head uses
the earlier block after proving the hashes share an ancestor. The wearable read
and marketplace heads check pending NFT transfers by block interval. The LAND cursor keeps the published
hash when it writes its fold marker. The third-party writer marks review
events explicitly. Old registry versions have a null review flag until the
registry job classifies them from an archive window bracketed by the published
checkpoint. Each event block must match an indexed checkpoint in that
publication. The replay stops before the first block without a checkpoint and
leaves omitted events pending. Existing
current-provider readers continue using the same state snapshots. Historical
readers require every relevant version through their block to be classified.
A review without a stored root reads as unapproved, as in the registry squid.

### Historical marketplace sale inputs

The Ethereum sales cursor watches the ERC721Bid contract's created, accepted and cancelled bids, purchases at both names controllers, and changes to venue fees and recipients in `shop.sale_fee_change`. Each bid event occupies one row in `shop.sale_event`; a creation keeps its `_fingerprint` as 0x-prefixed hex (`0x` when empty; step `0068` adds the column, and creations walked before it keep NULL). The walk's fold keeps Ethereum's legacy bids in `shop.nft_bid` with the Polygon fold's rules. Each `NameBought` occupies one row in `shop.name_purchase` with its caller, beneficiary, name and fee in MANA base units. The original controller burns the price. The second pays its configured fee collector. Multiple purchases in one transaction have distinct log positions. The walk inserts its rows with its cursor advance. A rewind deletes all three tables' Ethereum rows above the retained block in the same transaction.

On Ethereum and Polygon, `shop.sale_event.bid_fee` records the integer emitted by `BidAccepted`. Older rows can have a null fee. Replaying the original event fills it, including an emitted zero. The off-chain marketplace walk keeps each executed asset's `extra` bytes in `shop.trade_event.assets`. On Polygon the MANA leg can carry the royalty recipients chosen during execution. A replay of the same transaction and signature fills these bytes on older rows.

On a populated deployment, the schema object pass creates the successful-order and accepted-bid indexes on the event tables. To keep writes available during the build, run these statements outside a transaction before `catalyst schema migrate`.

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS nft_event_successful_order
ON shop.nft_event (network, block_number) WHERE kind = 'order_successful';
CREATE INDEX CONCURRENTLY IF NOT EXISTS sale_event_bid_accepted
ON shop.sale_event (network, block_number) WHERE kind = 'bid_accepted';
```

A Polygon store purchase ends at its `Bought` log. Each explicitly priced line matches one preceding `Issue` with the same transaction, collection, item and beneficiary, after the previous purchase in that transaction. Repeated copies keep their line order. After a complete replay of the purchase and its issuers, an unmatched line retains the explicit payment and has no indexed NFT sale. The sales cursor records historical changes to venue rates and recipients in `shop.sale_fee_change`. Rates take effect at their log position.

On an existing sale-event table, step `0064` creates the bid-fee check with `NOT VALID` to avoid a historical table scan under the migration lock. It enforces the check on every new or updated row. After the migration commits, validate historical rows in a separate transaction with `ALTER TABLE shop.sale_event VALIDATE CONSTRAINT sale_event_bid_fee_check`. Step `0068` creates the fingerprint check the same way; validate it with `ALTER TABLE shop.sale_event VALIDATE CONSTRAINT sale_event_fingerprint_check`.

The accounting job reads three mainnet cursors per network. Step `0064_shop_sale_accounting` leaves their new decoder version and verified height empty on upgraded databases. After the live walk catches up, each cursor owner uses spare request budget for historical windows of up to 10,000 blocks. It checks the stored tip hash around each window. When the log provider narrows a range until the request budget runs out, the cursor saves the smaller upper bound for the next attempt. Incomplete economic evidence withholds sales coverage at that window while the primary index continues to advance. A Polygon repair reads Issues only from named factory collections in the Polygon catalogue. Raw Bought lines remain available for replay when a late collection is discovered. The sale fold uses the same membership check before deriving executions, payments or seller attribution. A rewind clips the verified height. A repair changes the history revision even if the tip stays at the same height.

`shop.sale_execution` stores one row per store purchase, accepted bid, successful order, off-chain execution or NAME fee. `shop.sale_asset` and `shop.sale_payment` store the ordered asset and consideration legs. The asset ID combines the network, transaction hash, execution number in that transaction and asset ordinal. A block or log position can change when the same transaction is included on a replacement branch. Store line prices and single-asset prices with one currency support per-item counts. A catalogue-only bundle without per-asset prices retains the ordered assets and consideration for reconciliation. Its payments and payouts are excluded from public sales totals. Trades containing foreign NFTs remain in the primary trade event log. NAME fees have their own payment and no asset sale.

`shop.sale_payout` records the integer amount and recipient of each matched payment leg. Receipts are checked against their transaction, block hash and venue log. The split covers seller, creator royalty, venue fee, store fee and any division remainder retained by an off-chain payer. A missing receipt or ambiguous match leaves `settled` false. A missing receipt is retried. A trade consisting only of existing ERC-721 tokens has its token IDs in the trade event and needs no receipt. A trade that mints an item still reads the receipt for its issued token ID, even when there is no payment. Store mints read collection creatorship at the receipt block and reverse later changes in the same block to identify the seller separately from the payee.

The fold groups payments by currency. UTC-day rows keep gross volume, counts, NAME fees, creator earnings, venue fees, store fees and burns. The original NAME controller and fees paid to the registered Ethereum MANA burners contribute to burns separately from venue fees. Item and wallet rows keep priced activity per day. Wallet totals use the wallet's days, and first-purchase rows date the first buyer, seller and item relationship for cumulative distinct counts. Recomputing a day replaces its rows and recomputes all affected wallets. A rewind or same-height repair records the earliest affected block. The fold keeps the preceding executions and replaces groups for both removed and replacement UTC days. A newly backfilled collection keeps the prefix before the earliest late collection. Changes to covered collections bound the replay at the earliest old or new collection start.

`shop.sale_input_change` holds at most one pending change per accounting input and network.
The primary key serves the producer upsert and the network lookup before a refold. Each
record links the epoch and revision at publication to the latest writer version and names
the last unaffected block and its canonical hash. A null hash records conflicting
observations at the same predecessor height. This dispute survives later source writes
until accounting replays. The producer also marks the history dirty from block zero
so consumers using the numeric dirty boundary discard the disputed block. An operator rebuild of a later-deployed
input can retain sales from before that input's start. Historical repairs spend spare
RPC budget on the predecessor. Within one epoch, an existing dirty block still bounds
replay if a writer could not extend the version-linked record. A matching or earlier
unacknowledged boundary also covers subsequent changes at later heights. The accounting job validates the hashes, rechecks the versions
and pending records under the publication cursor locks, and consumes the proof in the
transaction that replaces the affected suffix. Reads resume when the publication covers the current input versions.

If the provider lacks the optional predecessor, the operator rebuild and historical repair
can still advance. Conflicting stored hashes for a single height require full replay,
even when that height is pruned or is also an input tip. If the stored hashes agree,
a missing predecessor leaves the same-epoch dirty boundary and other verified inputs usable. An unavailable retained publication header retries. A cross-epoch gap starts full replay. A transport or provider error retries with
the proof intact. Publication still requires the ordinary canonical input and window
headers. When the history cannot be linked, accounting also replays from the network start. Its first
transaction removes the old executions and recomputes affected UTC days and wallet totals.
The index process exports `catalyst_index_sales_full_replays_total` by network and reason
after the first replacement transaction commits. A fresh installation counts its first
publication under `missing_publication`. The reasons are `epoch_change`,
`revision_without_boundary`, `missing_publication`, `incompatible_publication`,
`boundary_hash_mismatch`, `boundary_hash_unavailable` and `no_surviving_prefix`. Subsequent catch-up windows advance
the new publication.

`shop.sale_publication` records the common block and hash and the three source identities and revisions. All three source tips must match the RPC branch. The accounting job locks and rechecks the input cursors before committing the facts and their marker together. Readers can obtain a read-only repeatable-read transaction for one network or both. Each requested network needs a recent whole-history publication, no newly owed history, matching source revisions and a recent accounting marker. The earliest of those freshness deadlines bounds use of the snapshot. A capped ordinary advance retains the previous freshness deadline until a near-head prefix earns a new one. Excluding an unlisted store issuer requires a complete Polygon factory cursor through the purchase. The fold saves the verified exclusion height on the factory cursor under the publication locks. A factory rewind clips that height to the surviving prefix. A rebuild clears it. A newly discovered issuer reopens repair even below a saved exclusion. The saved set in `shop.sale_covered_collection` bounds the next historical refold to additions, removals or changed backfill heights since that marker.

The sales publication identifies each asset by network, transaction hash, zero-based venue execution ordinal in that transaction, and zero-based asset ordinal in the execution. The execution ordinal counts raw successful orders, accepted bids, marketplace trades, distinct store Bought logs and NAME purchases by log order, before catalogue checks. Store Issue and transfer logs do not increment it. Re-inclusion preserves the relative order even when the transaction moves to a different block or its first log index changes. Adding a venue to this set requires a new publication version.

On a version 1 marker the fold ranks the persisted venue logs in the surviving prefix, stages the changed IDs, and replaces them in the same fenced transaction that publishes the new marker. The existing unique constraint remains valid throughout both updates. No historical receipts are needed for the ID repair.

Sales publication version 4 sums gross volume from positively priced NFT assets. A store payment belongs to its explicitly priced line ordinal. A trade can price one NFT when its consideration consists entirely of the network's registered MANA on the opposite side. USD-pegged legs enter the price after the canonical receipt proves the execution's converted MANA payments. Other token legs stay in the ledger for reconciliation and account roster evidence. NAME registration fees are accounted for separately.

The fold upgrades prior publications in the same fenced transaction as the new marker. It clears unsupported or unproved trade prices, replaces the affected UTC-day aggregates, recomputes wallet totals and first purchases, and refreshes the latest-sale rows for tokens whose MANA price was withdrawn. It preserves valid prices, execution and receipt evidence, and sale IDs from versions that already use stable IDs. Versions 1 and 2 also require their allocation rollup repairs.

A wearable or emote filter on `/v1/sales` requires a published items source. The page and its total include sales whose item proves a requested category. A sale without category evidence remains in unfiltered history. In mirror mode, a newly created item can appear after a later items pass. Wearable requests that include Ethereum also require its collections source. Ethereum v1 resales use the token's latest Issue at or before execution and the published v1 collection and wearable item to classify the sale.

A wallet-filtered sale with an unresolved seller withholds a response only when indexed evidence ties that wallet to the sale. Candidates come from the asset, the consideration beneficiary for its line, the item or collection creator, collection seeds and published creatorship transfers. An unresolved sale without a candidate stays out of address lookups. An unfiltered sales page that contains it returns HTTP 503. The fold logs a warning with the count of sales without a candidate on the days it recomputed.

`/v1/sales/royalties` reads a creator's published, priced resales and settled royalty legs in one snapshot. The route sums the proven payouts in wei and returns a collector address when one address received a positive royalty. Zero-royalty sales and payments split across several recipients carry a null collector. The sales ledger excludes bundles without an attributable per-asset price from the public sale set. An unresolved settlement in the requested window makes the whole read unavailable. The total sale count and royalty sum cover the window regardless of pagination.

The published sales readers use a 10-second PostgreSQL statement timeout. Recent unfiltered pages select asset keys in timestamp order and obtain the count from published daily rollups. Wallet lookups use indexes on the buyer, seller, payment beneficiary and collection item before enrichment. Filtered sales and proceeds pages cap the returned total at 5,000 or 25,000 for the requested page window. Sorting proceeds and checking unresolved seller evidence may still scan the seller's history. Seller summaries and store totals include the entire published history in scope.

**The trending signal.** `/v1/trendings`, `/v3/catalog/trending`, `/v3/catalog/creators`, the trending floor of `/v3/catalog/suggested` and the collection tiebreak of `/v3/catalog/suggest` rank on recent sales. On a node that serves the mainnet sales index (`MARKETPLACE_SALES_INDEX_ENABLED` on a mainnet node) they read them from the published history (`market::trending_sales`), on the route's own catalogue snapshot, as below. Elsewhere (a testnet, or the index off) they keep the collections subgraphs' `sales`: both readers required, 10-minute memo, the same window and order, at most the query's 1,000-row page per network, read with no connection held before the page's read. Those never held the off-chain marketplace's trades. So the two signals differ by the trades, and by a window holding more than 1,000 of a network's sales, which the subgraph signal cuts to its newest 1,000. A mainnet node with every subgraph URL unset reads only the native index, and a testnet node is unchanged.
- Both networks' sales publications must be valid and fresh. Otherwise the route answers `503 sales-index`. It checks the publications' deadline again when it answers, after the page read on the signal (a memoized ranking included), and answers the same once one has expired. The suggest tiebreak only drops.
- Per network, Ethereum first, the read takes every sale after midnight UTC `days` ago, within the published block, newest first and latest log first within a block. The window bounds the read. A safety cap of 50,000 rows per network (`TRENDING_SALES_SAFETY_CAP`) guards against a runaway read. A read that reaches it keeps the newest and logs a warning, with the network, the window's start and the cap, that the window's older sales may have been left out. A read of exactly the cap can't tell.
- A sale counts when it sold a catalogue item (no LAND, estate or NAME) at a positive price in the network's MANA, through the CollectionStore, a legacy order or bid, or a trade on the off-chain marketplace: an item's primary sale, an NFT's resale or an accepted bid. The fold prices a trade's asset only when it is the trade's single asset and the other side is MANA, plain or a USD-pegged leg the receipt proves was converted. So bundles, zero-price trades, unconverted USD legs and NFTs paid with NFTs stay out, as they do from `/v1/sales`. Like the other published readers, the read also leaves out every asset of a trade with several, priced or not. An Ethereum v1 resale has a token ID, not an item ID, in the ledger: its item is the chain-1 catalogue item named by the token's latest `Issue` at or before the sale (the collection's URN and the Issue's wearable ID), as the historical holdings read it.
- Each sale keeps its network. The readers key an item by network, contract and item ID, and the suggest's collections by network and contract: the two networks' contracts can share an address, and the catalogue's `contract-item` ids name no network. So a sale ranks only its own network's item, and the suggest lists two networks' collections at one address apart. The trending rail looks its items up by that key, with one representative listing and listing count per network, so a listing on one network never shadows the other's item. `/v1/trendings` reads each network's sold items with that network's filter, in batches within the item reader's 1,000-row page, so every sold item is ranked. The item reader takes an item's open listing on the item's own network, and the creators ranking counts a creator's collections by network and contract. When two networks' items tie on sales and volume, the network breaks the tie, so the rail doesn't depend on the order the lookup returns rows in.

These are the collections subgraphs' `sales`, read their way, plus the off-chain marketplace's trades. NAME registration fees are left out. These reads run on the catalogue read, under its statement bound, not the 10-second bound above. Each network's read walks `sale_execution_read_time` newest first, which leads with the time and so passes the other network's executions too, through its whole window. Polygon's published history at the end of November 2026 held 114 priced item sales in the 7 days to the 30th, 1,144 in 30, 3,467 in 90 and about 26,000 in 365. The busiest 7 days of that year held 2,641, and the busiest 90 days 8,387. The cap is about twice the year, so only a 365-day window of a much busier year reaches it.

The cost is about linear in the window's rows. It was measured on a scratch database shaped by that year's actual sale times, scaled ×1, ×2 and ×4, with zero-price and bundle trades and 6,000 Ethereum executions (mostly LAND and NAME). Each figure is a median, rows fetched, on a machine under parallel builds (load average about 30):
- a Polygon read of 7 days took 0.6 ms at the year's volume (2.3 ms at ×4);
- 30 days, 5 ms (22 ms);
- 90 days, 16 ms (63 ms);
- 365 days, 116 ms (461 ms);
- an Ethereum read, 0.3 to 12 ms.

So a read at the 50,000 cap costs about 230 ms, well under the catalogue read's statement bound. The 7-day readers read per request. The creators ranking is shared, as below, and reads its window once per publication advance per `days`. On a node with the native signal, the search suggest's tiebreak reads sales only when the query matches a collection, and then reads them on the request's own snapshot every time. Nothing is memoized, so the counts are exactly what that snapshot's sales publications and catalogue hold: about 19 ms for both networks' 90 days at the past year's volume, and about 40 ms for the busiest 90 days, rows fetched, as measured above. It checks the sales publications first, so a withdrawn or stale publication drops the tiebreak. The window's start is taken once per request and bounds the read. A dropped tiebreak is logged unless the history is merely unavailable (`503 sales-index`) or the fault was already logged (a 500). The creators ranking is memoized under each network's published height and generation as well as the catalogue copy, so neither an advance nor a replaced history serves a ranking of sales outside the request's snapshot; a warm ranking still checks the publications. Its key also holds the window's start, taken once per request and passed to the sales read, so a ranking never outlives its window's UTC day. The key leaves out `first`: a ranking keeps the route's largest page (60) and each request takes its `first` from it, so every page size takes one window read, and concurrent cold requests join the one in flight. The ranking is memoized only when that key names exactly what it reads: the native signal, and a catalogue whose every network the collections index's projection owns (every mainnet network), whose rows commit with the publication the copy names. A mirror commits its pages one by one, under a copy that names only its completed passes, and the subgraph's sales carry no identity. So a read that takes any network from the mirrors, or a node on the subgraph signal, ranks on its own snapshot for each request: a testnet's few sales, or the subgraph's page of at most 1,000 per network (itself memoized 10 minutes), but the whole window on a mainnet node still on the mirrors. The suggest tiebreak reads under a savepoint, so a failed read leaves the snapshot usable.

`/v1/owners/top` ranks a creator's current holders using the NFT folds and current item and collection metadata. Both mainnet sales publications must be ready. The same snapshot supplies MANA spend from the published sales of the creator's items. Ethereum v1 Issue logs identify an item within its collection and Polygon v2 token IDs encode the item ID. The query aggregates and ranks holders before paging, within a five-second statement timeout. The 30-second page cache is keyed by both NFT publications, the sales generations and heights, and the metadata proofs, including native catalogue projection generations and heights. Every request rechecks the publications on its snapshot. One cold owner-ranking request can run concurrently on its own permit. `/v1/items` reads distinct pickers for the returned item IDs using `picks_item_idx`. Picks by the same wallet on multiple lists count once.

Accounts, rankings and volume cache successful answers for 30 seconds across append-only advances. Each request checks the current publication and auxiliary sources in one snapshot. A rewind, replaced source identity, backfilled history or correction to a published sale changes the cache key. A withdrawn or expired required publication returns HTTP 503 even for a cached query. Warm hits bypass the query limits. Cold accounts and other analytics have separate limits of one and two concurrent reads. Sales pages have four. Seller summary, store stats, proceeds and the sales leg of activity share four slots. A request waits up to 250 milliseconds for a seller slot before opening the read transaction. Excess read requests receive HTTP 503. Activity logs when the wait expires and returns its available legs. The accounts address selector accepts up to 50 distinct wallets. Creator rankings check the items and Polygon collections catalogue copies and the Polygon collection log in the published sales snapshot. Each mirror's freshness budget and the index publication deadlines bound cached answers.

Day, week and month sales rankings select the active wallets from executions at or after the UTC cutoff. The collector page counts purchases and spend in the period, then counts historical relationships for its returned buyers on the networks where they bought during that period. Both queries run in the same sales snapshot. Period creators rank by mints or earnings in the window and retain historical distinct buyers and collections. An unresolved historical mint creator can still make the creator ranking unavailable.

Period creator rankings attribute mint counts and net mint amounts to the collection creator at the execution position. An indexed earlier transfer supplies the creator, or the first later transfer in the published prefix proves the previous creator. When the prefix has no transfer, the query uses a verified seed in that prefix or a catalogue row updated by the time of the latest published execution. A rewind deletes seeds beyond its retained block. A store mint uses the seller proved at Issue. Collectors and collections remain cumulative and use distinct buyer addresses and network/contract pairs. Settlement evidence is required for mints in the earnings period. Creatorship evidence also covers the older mints contributing to the cumulative relationships.

Lifetime primary sorts include a collection founder with delegated mints even when their seller sales are zero. They sort on attributed mint count or net mint amount and display the account's own lifetime seller sales, collections and earnings on networks where it founded a collection. The default lifetime earnings ranking requires seller sales. Founder attribution can use a Polygon catalogue row whose update time is covered by the published collection fold. While the walk is ahead of the fold, the latest event in the fold supplies that time bound.

Collector rankings count a priced purchase and its spend when the seller is unknown. Only identified sellers contribute to the distinct supported count. Market volume counts published priced assets and sums the recorded, allocated creator and protocol payouts. Missing payment splits leave those earnings amounts partial until the fold repairs them. Wallet proceeds retain their seller and payment proof requirements. Seller-filtered sales and wallet proceeds (page and summary) require published items and collections on every requested network. Either catalogue can link a wallet to a sale with an unresolved seller.

`shop.sale_analytics_day.unallocated_executions` counts distinct executions with consideration that could not be allocated to a priced asset or NAME fee, once per network, UTC day and payment currency. An execution with multiple unallocated legs in one currency counts once. An execution can be counted in more than one currency. These diagnostics contribute no sales, gross volume or payouts. Refolding a day replaces its counters. The fold records diagnostic coverage in `shop.sale_exclusion_coverage`, one row per network containing the public block number and generation. It fills historical counts when the coverage is absent or an older writer has advanced the block or replaced its generation. The coverage and counts commit with the public ledger. The public sale version stays at 5, so a version 5 API can serve the page and a version 5 writer can resume from that block.

Accounts read `shop.sale_account_total` for monetary totals. The sale fold credits net proceeds to the public seller, including the first same-currency consideration beneficiary of a mediated bid. Sale pages, seller evidence, account rollups and first purchases use `shop.sale_seller` for that identity. Payout recipients retain their separate fee and royalty amounts. The publication upgrade repairs the UTC days containing affected bids from stored evidence before readers use those totals.

The special-execution index supports scans of store, trade and NAME-fee executions by network, kind and published block. The unresolved-asset index bounds the seller-evidence scans to priced bids and assets whose seller is missing. Token history uses the priced token lookup, with contract as a further constraint, and sale-type pages use the priced kind and block lookup. The creator ranking uses `collection_event_creatorship_position_idx` to find the transfer before or after a mint. The index adds one entry per creatorship transfer.

The schema object pass creates the sales read indexes. On an existing large ledger, prebuild the definitions in `schemas/30_shop.sql` with `CREATE INDEX CONCURRENTLY` outside a transaction before running `catalyst schema migrate`. Inspect `pg_index.indisvalid` and `pg_get_indexdef(indexrelid)` for each prebuilt index. If a build was interrupted, drop its invalid index concurrently and rebuild it before the migration's name-based check.

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS collection_event_creatorship_position_idx
    ON shop.collection_event (network, contract_address, block_number, log_index)
    WHERE kind = 'creatorship_transferred';
```

### Wallet activity transfers

The transfer leg of `/v1/activity` reads `shop.nft_event` transfers: the collections' wearables and emotes on both networks, and DCL names. Each network is read inside its sales publication snapshot (`sale_fold::snapshot`, REPEATABLE READ, READ ONLY), up to the published block. The sales fold has proven the settlement inputs of the `nft`, `sales` and `trade_events` walks through that block, on the published branch. A network without a valid publication contributes no transfers, so a testnet node or a node without the sales index serves none.

On Ethereum the same snapshot also reads LAND and Estate transfers from the land-authz log, `land_authz.authz_event` rows of kind `transfer`, with the category `parcel` or `estate` by registry. They follow the same rules: sent and received, a mint left out, never a transfer to oneself, and a transfer that settled a public sale of the ledger shows only as that sale. They are bounded by the lower of the sales publication and the land-authz fold (`index_cursor.folded_block`). The read runs only while, on that snapshot, the land-authz index of the node's registries is ready (`indexer::observation_ready`) and no transfer row lacks its sender or transaction. Otherwise the collections are still served and the leg names `land-authz-index`.

The land-authz walk stores each transfer's sender (`from_address`, the log's topic 1) and transaction (`tx_hash`). Every other kind leaves both NULL. Step `0073_land_authz_transfer_parties` adds the two columns, and the rows indexed before it hold NULL. The indexer's transfer repair (`indexer::repair_transfer_parties`) runs after each published pass, within the pass's remaining request budget and the 30 s repair limit. It fills those rows oldest first, only up to the cursor's checkpoint (at least 128 blocks deep, past finality). Each window of at most 50,000 blocks re-reads the registries' `Transfer` logs between two reads of the checkpoint block, and both reads must answer its recorded hash. A row takes the values only from the log at its own position, with the same token and receiver. If any due row in the window is left unfilled, nothing in that window is committed and the repair logs the row and stops. That happens when the row's log no longer matches the chain, which a replay re-reads, or when the endpoint served the log without its transaction. The folds and the map grid read neither column, so the repair does not count as a rewrite (`rewrites`). LAND rights stay served throughout: the repair runs only after the pass has published its fold and never touches a column the fold or the rights readers use. Each window costs two header reads of the checkpoint block and at least one `eth_getLogs`, all counted in `LAND_AUTHZ_INDEX_REQUESTS_PER_PASS` (50 by default), and one `UPDATE` by position. A pass with nothing to index leaves room for about 15 windows. On the database, each window is the due-set probe and an `UPDATE` of its rows through `authz_event_transfer_unrepaired_idx`; see METRICS.md for the measured costs and an estimate of the whole repair. Completeness check: `SELECT count(*) FROM land_authz.authz_event WHERE kind = 'transfer' AND (from_address IS NULL OR tx_hash IS NULL)` is 0.

Each side of a wallet walks its own partial index, newest first, until it has 500 rows. `nft_event_transfer_from_idx` covers transfers out and `nft_event_transfer_to_idx` covers transfers in, both on `(network, address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer'`. They walk in the order the activity merges in, so a legacy row with time 0 cannot displace a newer transfer from the cap. Each candidate is checked against the ledger's public sales of the token in its block (`sale_asset_read_token`, then the execution's primary key). A wallet whose recent transfers are mostly sales walks more rows to fill its cap.

The nft walk records each log's transaction hash. Rows indexed before this change keep NULL until their log is read again. A replay fills a missing hash only from the same log (same emitter, token, parties and payload) and never replaces one.

LAND and Estate rows walk the same way: `authz_event_transfer_from_idx` and `authz_event_transfer_to_idx`, on `(from_address | account, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer'`. Each candidate is checked against the ledger's sales of the token in its block, with the registry as the contract. `authz_event_transfer_unrepaired_idx`, on `(block_number)` over the transfers without a sender or transaction, gives the repair its next row and the read its readiness probe. It empties once the repair is done.

On a populated deployment, the schema object pass creates both indexes. To keep writes available during the build, run these statements outside a transaction before `catalyst schema migrate`.

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS nft_event_transfer_from_idx
ON shop.nft_event (network, from_address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
CREATE INDEX CONCURRENTLY IF NOT EXISTS nft_event_transfer_to_idx
ON shop.nft_event (network, to_address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
```

The land-authz indexes need the columns of step `0073_land_authz_transfer_parties`. Run them after that step, or let the object pass create them; on the synthetic fixture each took under half a second.

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS authz_event_transfer_from_idx
ON land_authz.authz_event (from_address, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
CREATE INDEX CONCURRENTLY IF NOT EXISTS authz_event_transfer_to_idx
ON land_authz.authz_event (account, block_time DESC, block_number DESC, log_index DESC) WHERE kind = 'transfer';
CREATE INDEX CONCURRENTLY IF NOT EXISTS authz_event_transfer_unrepaired_idx
ON land_authz.authz_event (block_number) WHERE kind = 'transfer' AND (from_address IS NULL OR tx_hash IS NULL);
```

See the [synthetic fixture measurements](METRICS.md#wallet-activity-transfers) for index sizes, build times and reads. Production table sizes have not been measured.

### Latest sale per token

`/v1/nfts` serves `soldAt` and its recently sold sort from every public sale: orders, accepted bids, single-asset trades and Polygon store mints. `shop.nft_last_sale` holds each token's latest public sale under the rule in `sale_reads/public_sales.sql`: a positive price in the network's MANA, and a trade only when it moved one asset. The sales fold writes the table in the transaction that publishes each window. A window's sales replace a token's older row. A changed history deletes the ledger past the prefix the fold keeps, and in the same transaction each token whose latest sale lay past that prefix takes its latest earlier sale or leaves the table. A reverted sale is therefore never kept.

`sale_publication.last_sale_through` records the block through which the table holds every published sale. `last_sale_generation` records the publication generation the table was kept for. Each pass applies the ledger past `last_sale_through`, at most 5,000,000 blocks at a time. Once the table is current, that is the new window itself. After step `0078_shop_nft_last_sale` adds the columns, or after a rebuild, it is the earlier history. A receipt can be retried after its block is covered and set the token ID of a trade's mint. The pass then recomputes those tokens' latest sale from the ledger and keeps a later sale. Every writer rotates the generation when it replaces the history or corrects a published sale. A writer from before step 0078 does so without touching the table or these columns, so they no longer match. The table is then not read, and the next pass of a current writer deletes the network's rows and refills them from the start. It does the same when the coverage is cleared. The schema object pass creates the table.

A `/v1/nfts` read checks the publication of each network its page can return, on the read's own snapshot (`sale_fold::last_sale_networks`). The publication must be valid and fresh, as the sales reads require, its table must be kept for its generation, and `last_sale_through` must reach its block. For such a network, `sold_at` is the later of the token's latest legacy `OrderSuccessful` (`shop.nft.sold_at`, or the LAND source's subquery) and its row in `shop.nft_last_sale`, joined on the primary key. Elsewhere, including on a testnet node, `sold_at` keeps the legacy order alone. On a walker, a shallow NAME page of any sort reads the index instead of the marketplace graph when the Ethereum latest sales are admitted on the snapshot that supplies its rows, because the graph's `soldAt` counts other sales. Such a page follows the index path's rules: the `first + skip` window, and the trades mirror's readiness on the same snapshot when it filters or sorts on orders. Admission is checked at the request's clock, and the page's values and order use that answer. An ordinary shallow page can read the graph when the names index or the latest sales are not ready. Without a configured marketplace graph, such a page answers the unavailable envelope of the index source it waits for (`nft-index` or `sales-index`), not `marketplace-subgraph`. A page filtered or sorted by orders uses the native page even when the latest-sale display is unavailable, and returns the named readiness response if its required listing sources cannot answer.

The recently sold sort reads the capped total first, on the same snapshot. With enough candidates and no owner, lessor or on-sale-only filter, each source is walked in three parts. Enough means at least 400 per row of the `first + skip` window, or more than the cap with a window of at most 12,500. The parts:
- its tokens with a latest sale, walked newest first through `nft_last_sale_recent_idx` (`(network, sold_at DESC, contract_address, token_id)`), each sale looking up its token by primary key;
- its tokens with a legacy order, walked newest first through `nft_sold_order_idx`. For LAND, the registries' `OrderSuccessful` events in `nft_event_successful_order` are aggregated per token and sorted, so that part's cost follows LAND's order history rather than the window;
- its tokens with neither, by contract and token.

A part stops after `first + skip` rows under the filters. A token's `sold_at` is the later of its two times, so the page's window lies within the first two parts' rows (a token in both is kept once) followed by the third's. Ties are broken by contract, token and then network: the same contract address and token ID can be held on both networks.

The walk has a budget: half the capped total, in index rows of each sold part of a collection or NAME source. Each such part reads that many rows of its index on its network, newest first, under a `LIMIT` before any filter, so it never inspects a row past them, however many rows share a sale time. When a part finds fewer than `first + skip` rows among them and its index holds a row past the budget, the page returns no row and is read again, sorted whole. The one-row probe past the budget runs only for a part that fell short. A filter that keeps many tokens but few sold ones, such as a large, rarely sold collection, so reads at most that budget instead of walking every sale of the network. With fewer candidates, the page reads and sorts them whole from the filters' own indexes, which costs less than walking for matches.

The tests:
- `the_recently_sold_lane_pages_like_the_whole_set` compares the walk with the whole sort over every source, every admission and windows that cross into the unsold tokens. Under small budgets it checks that a walked page is either the whole sort's or empty.
- `the_walk_reads_a_bounded_prefix` covers the budget's routing. It includes a sale time shared by more tokens than the budget, where the filter's tokens lie past the budget: the walk misses, the page is sorted whole, and the plan shows at most the budget plus one row read from each index.
- `a_token_on_both_networks_pages_by_network` pages a token held on both networks, sold at the same time and unsold, one row at a time, through the walk and the whole sort.

See the [synthetic fixture measurements](METRICS.md#recently-sold).

### Badge processor

The writers of evaluated progress are four leased jobs
(`social/src/badges/jobs/`, on where `BADGES_PROCESSOR_ENABLED`, off by
default, and social writes are), each a reader of tables other areas own, with one row of
`social.badge_cursors` per source:

- `social.client_events` by `seq` (citizen, traveler, walkabout, moves
  master, social butterfly, vertical voyager), traveler resolving a parcel's
  scene title through `content.active_pointers` and `content.deployments`.
  The values are the client's claim, as upstream took them, within bounds:
  a `walked-distance` event counts at most 10,000 steps (the explorer
  reports on thresholds far below it), a `vertical-height-reached` height
  above 5,000 m is passed (no scene is that tall; one without a height, as
  the Unity explorer sends it, counts as reached) and a `passport-opened`
  receiver must be a wallet address. Times are Segment's `received_at`, as
  upstream stamped arrival, so a client cannot backdate or space its events.
  Segment stamps a whole batch with one `received_at`, so emotes or scene
  stays a client delivers late in one batch (after a retry or offline)
  collapse into one minute or one moment: a deliberate trade against
  client-set times;
- `content.deployments` by `id` (rarity badges, profile pro, land architect,
  the store half of open for business), a wearable's rarity from its active
  entity or `shop.items`;
- `shop.sale_event` (`mint`, `bid_accepted`), `shop.trade_event` (`traded`)
  and `shop.nft_event` (`order_successful`) on Polygon by (block, log index),
  each up to its index's publish marker in `shop.chain_cursor` (a fold
  published within 30 minutes, a cursor bound to chain 137 and out of
  quarantine; a pass walking past it does not withdraw it), read in the
  snapshot that reads the page (emotionista, fashionista; one step per transaction hash, a legacy order
  indexed before `nft_event.tx_hash` was recorded counted by its chain
  position until a re-index fills the hash). An off-chain good counts for
  its `beneficiary` in `trade_event.assets`; a legacy order bought by a fiat
  or cross-chain relay, a fee-taking order router or a CreditsManager counts
  for the recipient of the relay's own first `transfer` of the token after
  the order in the same block (older transfer rows keep no transaction hash), and
  for nobody while a relay holds it (one `nft_event_token_idx` probe per
  such order). Step
  `0040_shop_nft_event_tx_hash` adds `tx_hash` as a nullable column without
  a default (catalog only, no row rewritten); it takes ACCESS EXCLUSIVE on
  `shop.nft_event`, held until `migrate` commits, so the nft index's writes
  and the reads of the table wait for the rest of the migration. A sale of
  an item `shop.items` lacks holds its log's cursor until the item is
  mirrored or the items mirror completes a pass an hour after the sale (a
  pass walks every item, minutes at the defaults); then it is passed without
  effect. Once the collections index owns Polygon, every sale with an item
  waits instead until the index's publication covers its block, row or not,
  however long that takes (the notices' rule, `ItemWait::decide` in
  `catalyst_chain_index::catalogue`); a sale older than
  `BADGES_EVENT_MAX_AGE_SECS` gets no badge and never waits, and one that
  grows older than it while it waits passes without a badge, as under the
  mirrors. The page,
  its goods' item types and the wait come from one snapshot. The sales job
  starts when `MARKETPLACE_MIRRORS_ENABLED` enables the items mirror or
  `MARKETPLACE_COLLECTIONS_INDEX_OWNS` includes Polygon;
- recounts of `shop.items` and `shop.collections` on Polygon (once
  `shop.mirror_state` records a complete pass, or, once the collections
  index owns Polygon, while its descriptive verdict holds; the verdict, the
  candidates and the creators' items come from one snapshot) and of accepted
  `social.referral_progress` rows, read in the job's own transaction
  (creators, the collection half of open for
  business, referral), for the wallets whose stored steps are behind. A
  creator's steps are the size of their item set, never below the stored
  count, so an imported item id in another format is not counted twice. A pass
  walks those wallets in address order and records the last one recounted
  (`badge_cursors.resume_after`), so a wallet the evaluator cannot move (an
  imported document whose flag is truthy but not `true`) never starves the
  ones after it; `position` counts completed passes. A batch reads its
  creators' items in one statement through `items_creator_lower_idx`
  (`lower(creator)`: the mirror lowercases, no constraint says so): 20 ms
  for 200 creators on 1M synthetic items (781 MB), where the unindexed
  per-creator read scanned the table once per creator. The candidate scan
  itself reads the table once per batch (150 ms on the same rows). The
  object pass builds the index non-concurrently in the migrate transaction,
  SHARE on `shop.items` until it commits (the mirror's upserts wait): 1.7 s
  on those rows; it can be
  built beforehand with `CREATE INDEX CONCURRENTLY` and the definition of
  `schemas/30_shop.sql`.

One transaction holds a batch (`BADGES_PROCESSOR_BATCH_SIZE`, default 200):
the cursor row `FOR UPDATE`, the batch's progress writes through
`apply_progress` and the cursor advance, so a database error rolls the batch
back and the next tick reads the same rows; a row an evaluator cannot read is
logged and passed. Invariants: a cursor never moves past a row it did not
pass; its first pass records the source's head and replays no history; a
recount's first pass writes no notification.

The id cursors (`client_events` by `seq`, `deployments` by `id`) never skip a
committed row. A sequence value is drawn before its transaction commits, so
ids become visible out of order: the sync flushes insert concurrent batches,
and a younger transaction can hold a lower id than rows an older one already
committed. A batch therefore passes every visible row past the cursor and
records each run of ids it passed without seeing in
`social.badge_cursor_gaps` (`lo..=hi`, the `horizon` and `seen_at` of the scan
that found it). The invariant: every id at or below a cursor's position is
processed or inside a gap of that source. Each batch first re-reads the gaps
and processes the rows that appeared (out of id order, as upstream's queue
delivered them), then drops a gap only when both hold:

- its `horizon` is at or below the `xmin` of a snapshot taken before the
  re-read that still misses it. The horizon is the transaction id of the
  batch that found the gap, which reads the cursor without a lock, scans,
  and only then locks the cursor row, which assigns that id: every
  transaction that had an id at the scan, so every one that could hold an id
  of the gap, has a lower one. (A snapshot's `xmax` is one past the highest
  completed id; a transaction still running can be above it.) Once `xmin`
  reaches the horizon all of them have ended, and a committed row would have
  been visible to the re-read. A batch that finds the cursor row changed when
  it locks it (a second runner after a lease expiry) writes nothing;
- it is older than the grace (600 s) and was then re-stamped. A writer draws
  the value inside its INSERT before it takes its transaction id (the row's
  default is evaluated before the heap insert assigns the id), so a writer
  between the two at the scan is not under the horizon. Usually that window
  is one row's projection, but an `ON CONFLICT` pre-check can wait in it on
  another open transaction inserting the same key. So the first batch past
  the grace replaces the gap's `horizon` with its own transaction id
  (`restamped`), and the gap is dropped only once `xmin` reaches that one
  too: every transaction such a writer could be waiting on has then ended.

Values that never commit (a rolled-back flush, a value an `ON CONFLICT DO
NOTHING` burned, as a concurrent duplicate Segment delivery does) are what
expire. A long
write transaction anywhere on the cluster delays expiry, never a row: rows
are processed as soon as they are visible. A source holds at most 5,000 gap
ranges; at the cap its cursor passes no row that would open another until
gaps resolve (it holds, it does not skip): alert on
`badges_processor_cursor_gaps` well before 5,000. The first pass starts at the
head, so a row still uncommitted below the head when a cursor is created is
history and not read. Each tick publishes, per source,
`badges_processor_cursor_lag` (ids behind the head; blocks behind the
published block for the sales logs), and for the id cursors
`badges_processor_cursor_gaps` and `badges_processor_cursor_oldest_gap_seconds`:
a cursor that stops advancing shows as a growing lag, and a horizon held by a
transaction left open on the cluster as gaps that keep ageing. A deployment stored
more than `BADGES_DEPLOYMENT_MAX_LAG_SECS` (default off, as upstream had no
such filter) after its entity timestamp is history a syncing node caught up
on and is passed without effect; `BADGES_EVENT_MAX_AGE_SECS` (default off) is upstream's
`EVENT_PROCESSING_MAX_AGE_IN_SECONDS`. Step `0038_social_badge_processor`
adds `seq`; the object pass creates `social.badge_cursors`,
`social.badge_cursor_gaps` and both indexes.

The `friend_first_wear` notification producer
(`social/src/notifications/first_wear.rs`, leased `friend-first-wear`) reads
`content.deployments` by `id` through the same id cursor and gap records,
under source `friend_first_wear`: the signer's `entity_timestamp` is not
storage order (a local deploy may be signed up to 15 minutes ahead, a synced
one long before), and a cursor on it would skip every profile stored after
one signed later and every tie past a page edge. Its first pass starts at the
head. A batch seeds baselines and claims first wears (`social.worn_history`)
and stores their notification obligations in `social.first_wear_outbox`
in the transaction that advances the cursor. The queue retains the wearer
name and URN independently of deployment retention. Its batch is
`BADGES_PROCESSOR_BATCH_SIZE` deployments, its gap grace the id cursors'
(600 s), and it publishes the same lag and gap gauges under its source. A profile the
node stored more than 24 hours after its entity timestamp is history a
syncing node caught up on and is passed without effect; the lag is measured
at storage, so a stalled producer still works through its backlog.
`social.first_wear_cursor` is no longer read.

First-wear intake pauses at 5,000 queued obligations. A final deployment batch
can cross this threshold. The queue continues to drain when intake is paused or
fails. The worker claims up to 16 due wears in one statement, ordered by
`(retry_at, address, urn)`. A two-minute reservation makes interrupted work
eligible again. It starts at most 50 pages and stops starting items after one
minute per drain. Each item's lookup has a 20-second timeout.
Losing the job lease cancels the pass.

The lookup reads the node's Shop catalogue
(`shop::market::catalog::on_sale_item`, wired by `serve`). It asks for the row
`/v2/catalog?urn=<urn>&network=<its network>&isOnSale=true` answers, so "can
be bought" follows the catalogue's own rule:
- the item mints (store-minted with stock, or a v3 mint), or
- an open legacy order or v3 resale of one of its tokens stands, attributed to
  the item as the catalogue attributes it (an Ethereum v1 token by its wearable
  id).

Only collection items (`collections-v1` and `collections-v2` on Ethereum or
Polygon, `polygon` read as `matic`) are looked up. Third-party, off-chain and
testnet URNs complete without a lookup, so they spend no retries and pause no
network. The read needs a node that walks the nft index, which every mainnet
node on the mirror posture does; elsewhere the lookup answers "nothing to buy"
at once. On a walking node it reads the book and trades indexes and the
catalogue rows under the catalog route's readiness, scoped to the URN's
network. The lookup itself queries no subgraph; where the catalogue is still
mirrored, the mirror job feeds the rows it reads. A catalogue, book or
trades copy that cannot answer now is a
transient failure: the wear is retried, not dropped. An item without a name
is not notified.

Failed or timed-out lookups retry after the notification delivery
backoff (30 seconds, doubling per failure). The fifth failure ends the
obligation. Each drain expires obligations 24 hours after the wear's signed timestamp
or enqueue time, whichever came first. The worker logs expiry counts and pauses
in intake. Two consecutive transient failures on one network pause lookups on
that network for the rest of the drain, leaving the other network eligible. Lookups the
catalogue refuses (a 4xx), a node without an item source, unknown or unbuyable items,
no active friends and suppressed recipients also complete without a notice.
The wear stays in history after completion. External reads run outside the
completion transaction. A transaction advisory lock serializes recipient rate
checks with notice insertion, delivery intents and removal of the obligation.
The foreign key cascades removal of a history row to its obligation.

### Presence badges flow

Input is every verified LiveKit join and leave (the gatekeeper's
`RoomEventStore`), including one the gatekeeper's own session ordering
supersedes, such as a reconnect's old leave that follows the new join: wallet
identities only, scene and world rooms only, with LiveKit's participant sid as
the session. The webhook inserts each into `social.presence_events` before it
answers, keyed by LiveKit's event id, so a redelivered webhook is one row; a
failed insert answers 503 and LiveKit delivers the event again. Only events in
a place a badge could count now are kept: a 5 s snapshot of the published badges' worlds, parcels and the
scene entities deployed on them (one GIN-indexed `entity_pointers &&` read),
with the engine's lookahead and lookback. A scene entity the snapshot does not
know (a redeploy since) is looked up by `entity_id` in the webhook that carries
it, under the webhook's lock stripes, and dropped
only when it is deployed off every badge parcel; one the node has not synced
is kept for the engine, which leaves it queued (and the wallet's later events
behind it) until the scene syncs, trying it again after 5 s, doubling up to
5 minutes, and matching no parcel after an hour or at once while 1,000
events already wait (so made-up scene ids bound the retry work). Waiting
events are counted once (`scene_not_synced`), gauged as
`badges_presence_waiting_events` and left out of the oldest-age gauge.
Every event is kept when the snapshot cannot be read.
A badge published or moved earlier is seen within 5 s; joins before that are
not counted, and the player's next join is. Expected volume is every
join and leave of the scene and world rooms of active presence badges
(unmeasured); rows other than waiting ones live only
until the next pass of the leased `badges-presence` job (5 s), which applies
up to 500 in `seq` order, one transaction per event that deletes it, so the
queue is its own cursor and a row committed behind a later `seq` is still
there on the next pass. The clock (bookkeeping times and the 5-minute future
guard) is read per event, so a long drain stays current. Only a deterministic
failure counts toward dropping an event (after 3 passes, logged and counted);
a connection, pool, timeout, conflict or failover error is retried on the next
pass without counting until the event has been queued for an hour, then counts
too, so one event cannot hold the queue. `badges_presence_queue_oldest_seconds`
reports the age of the oldest queued event of a wallet not waiting for a
scene, each pass (one `presence_events_seq_idx` scan that stops at the first
such row); a failed read keeps the last value, counts in
`badges_presence_queue_age_read_failures` and does not fail the pass.

Every presence transaction first takes one advisory lock: the engine and the
`badges-presence-sweep` job are a single writer fleet-wide, so the runtime
tables need no per-session locks. The runtime state is upstream's
(`presence_visits` keyed by badge, wallet and room, cascading from
`presence_badges`; `presence_applied_events`, `presence_pending_leaves` and
`presence_absence_facts` keyed by their facts), in epoch milliseconds where a
value meets a LiveKit event time or the `intervals` document. Indexes follow
the statements: `(wallet, realm_name)` for a leave's open visits,
`opened_at` and `(last_checked_at, opened_at)` for the sweeper's due visits,
and each fact table's retention column for the bounded prune (batches of
`BADGES_PRESENCE_PRUNE_BATCH_SIZE` rows, 1,000 by default, per table until one
comes back short, at most 20 per sweep, after the redelivery window,
`BADGES_PRESENCE_APPLIED_EVENTS_TTL_SECONDS`, 7 days by default). Completed badges are left out in one statement per event,
so a wallet with nothing left to earn in a place records no visit or pending
leave there. A scene badge resolves
the event's entity to its parcels through `content.deployments` (`entity_id`
is unique); a world badge compares names. Progress is written through
`apply_progress` with the progress document `{ steps, intervals }` kept as
upstream writes it, so an imported document resumes. As upstream's catalog
requires, a badge is counted only when its row is single (not tiered), its
`criteria_steps` is its rule's (`required_seconds` for a stay, 1 for a visit)
and no evaluator or import of its own (other than a one-time import) writes
it; another row is skipped and counted as `badge_invalid` (logged once per
badge and reason), so the
flow never overwrites another writer's progress. Invariants: a session
counts only from its own join to its own leave, never past the first
occupancy observation that missed the wallet; an ended session never reopens
for that badge; overlapping connections count once; a stay completes at the
instant the union reaches `required_seconds`. A grant writes its
`badge_granted` notification unless `BADGES_PRESENCE_GRANT_NOTIFICATIONS` is
false. The sweeper reads this process's LiveKit occupancy observation
(`comms::presence`) and only closes visits; no observation, or an empty one,
changes nothing. `BADGES_PRESENCE_SWEEPER_ENABLED=false` stops only these
occupancy checks; the maximum age and the prune still run.

Upstream's tuning is environment settings, in seconds and with upstream's
defaults (shared with `presence::Settings::default()`; each duration at most
30 days, each batch at most 100,000):
`BADGES_PRESENCE_EARLY_JOIN_LOOKAHEAD_SECONDS` (21,600; 0 keeps no early join),
`BADGES_PRESENCE_OPEN_VISIT_CHECK_AFTER_SECONDS` (900),
`BADGES_PRESENCE_OPEN_VISIT_MAX_AGE_SECONDS` (86,400),
`BADGES_PRESENCE_APPLIED_EVENTS_TTL_SECONDS` (604,800),
`BADGES_PRESENCE_ABSENT_EXPIRE_AFTER_SECONDS` (3,600),
`BADGES_PRESENCE_SWEEP_INTERVAL_SECONDS` (60), `BADGES_PRESENCE_SWEEP_BATCH_SIZE`
(100), `BADGES_PRESENCE_PRUNE_BATCH_SIZE` (1,000),
`BADGES_PRESENCE_GRANT_NOTIFICATIONS` and `BADGES_PRESENCE_SWEEPER_ENABLED`
(both true). Upstream names them without the `BADGES_` prefix and gives the
sweep interval in milliseconds.
### Adding a badge

A running node takes a new badge through the bearer-gated catalog routes
(`social/src/badges/catalog.rs`, bearer `CATALYRST_BADGES_ADMIN_TOKEN`, writes
refused while `SOCIAL_WRITES_ENABLED` is off). A schema step cannot insert
catalog rows, and the bootstrap seed reaches only new databases.

1. `PUT /badges/badges/{id}` with the definition in the shape `GET
   /badges/{id}` reads: `name`, `description`, `category` (upstream's enum),
   and either `criteria: {steps}` (a single badge) or `tiers: [{tierId,
   tierName, description, criteria: {steps}}]` in tier order (a tiered one,
   steps strictly increasing). `assets` (`{"2d": {...}, "3d": {...}}`, paths
   relative to `BADGES_PUBLIC_ASSET_BASE_URL`) defaults to upstream's CDN
   layout: `<id>/{2d,3d}/...` for a single badge, `<id>/<slot>/{2d,3d}/...`
   for a tier whose id is `<id with _ as ->-<slot>`; any other tier id names
   its assets. Every problem is one 400. A new badge is created unpublished
   and invisible (201); a repeated `PUT` replaces the content in place (200),
   keeping publication, archive and `created_at`. A `PUT` that would remove a
   tier a wallet holds, or switch a badge with player rows between single and
   tiered, is a 409 and changes nothing; a removed tier nobody holds is
   deleted from `badge_tiers`. Player rows are never written: a lowered
   target awards on the wallet's next progress write (for a processor badge
   other than traveler, the next one that gains steps, one tier per step or
   event), not retroactively, and a tier added above a completed badge
   leaves it complete until such a write.
   A badge takes at most 32 tiers, each `2d` or `3d` at most 8 files, and
   the badges routes refuse bodies over 1 MiB (413), the backfill's over
   64 MiB and an art upload's over 16 MiB.
2. Make the art reachable: upload it to the CDN that
   `BADGES_PUBLIC_ASSET_BASE_URL` names (upstream's by default), or, when the
   base is `<node>/badges/assets`, put each file into `BADGES_ASSETS_DIR`
   under the same relative path: mirror it there, or `PUT
   /badges/assets/{path}` with the admin bearer and the PNG as the body (204;
   only a path the badge or one of its tiers names, else 404). The upload is
   written on the process that receives it, so every process serving the
   badges routes must mount the same directory (a shared volume).
3. `PATCH /badges/badges/{id}` `{"published": true}`. The badge is listed and
   awardable. An active badge with no evaluator, backfill import or presence
   configuration (`social.presence_badges`) is named in a warning at startup,
   since only console grants award it.
4. Grant it per wallet with the console grant (`POST
   /badges/users/{address}/badges/{id}`), which awards it through
   `apply_progress`.

Retire a badge with `PATCH {"archived": true}`: it stays listed and kept by
its earners, and `apply_progress` answers `NotAwardable`. `{"archived":
false}` reopens it. `{"published": false}` hides a badge and is a 409 once
any wallet has a row of it. Each upsert (with the definition it wrote) and
each publication or archive transition appends a row to
`social.badge_catalog_audit`; `badge_admin_audit` keeps per-wallet grants and
revokes, whose `address` a catalog write does not have.

## Transak access token

`shop.transak_access_token` (`schemas/30_shop.sql`) holds the one Transak
partner access token every replica uses (`shop/src/market/transak.rs`). Transak
invalidates its previous token whenever it issues a new one, so the token is
shared rather than kept per process.
- **Read:** each Transak call reads the row by its primary key while
  `expires_at` is more than 60 s away.
- **Claim:** otherwise one task per replica, behind a process mutex, claims the
  refresh. The claim is one autocommit `INSERT … ON CONFLICT DO UPDATE` that
  sets `refreshing_until` (15 s). It succeeds only while no claim is live and
  the row still needs a new token: none, about to expire, or still the token
  Transak refused with 401.
- **Refresh:** the claimant calls Transak holding no transaction or
  connection, then stores the token with an `UPDATE` that clears the claim.
- **Others wait without a connection.** Waiting tasks of the replica wait on
  the mutex. Other replicas reread the row every 250 ms while a claim is live.
- **Failure:** a failed refresh keeps the claim for 10 s, and the replica fails
  its callers at once for as long, so nobody calls Transak again in the
  meantime.
- **401s:** a refresh driven by a 401 runs at most once per 30 s
  (`refreshed_at`).
- **Volume:** one row, a few hundred bytes. Refreshes happen about once every
  7 days (Transak's token life), plus one per `PUT /v1/transak/access-token`.

The token is a bearer, so it is never logged. The schema object pass creates
the table (`catalyst schema migrate`), and no step is needed.

## Market chain index cursors

`shop.chain_cursor` holds one row per projection: an index (`nft`,
`trade_events`, `rentals`, `rentals_sepolia`, `mana_transfers`, `sales`, `committee`,
`third_party_registry`, `collections`) on one network (`ethereum`, `matic`). A window commit writes it once, and so do a
fold record, a publish and a rewind; the table stays at a dozen rows.
`shop.chain_checkpoint` holds each projection's recovery points (see
"Reorgs").
Publication also clears acknowledged projection writes. See
[Fold-written projections and their publication](#fold-written-projections-and-their-publication).

A catalogue database serves one Ethereum/Polygon pair. The NFT worker uses
`MARKETPLACE_INDEX_CHAIN_ID_ETHEREUM` and `MARKETPLACE_INDEX_CHAIN_ID_MATIC`
to select mainnet (1/137) or Sepolia/Amoy (11155111/80002). Its RPC must
serve that chain. The mirror posture derives the testnet defaults from
`ETH_NETWORK=sepolia` when the operator leaves the IDs unset. At startup
the preset and its RPC defaults resolve `ETH_NETWORK` aliases to the same
mainnet or testnet pair, ignoring case and surrounding whitespace. Then
the catalogue writer checks the pair against
`ETH_NETWORK` and the database binding. The API process leaves the binding
to the index writer, even when they share settings. Each database can have independent
Ethereum and Sepolia Rentals histories.
The `nft_catalogue_pair` row in `shop.worker_progress` identifies the pair.
`shop.mirror_state.chain_id` identifies each mirror's completed chain-bound
copy. A new source starts from page one. When a chain-bound catalogue RPC is
configured, the mirror compares a confirmed graph block hash against that RPC.
On mainnet the mirror chooses the block the network's confirmation depth
behind the lower of the graph and RPC heads. Both mirrors persist that hash
with their keyset and read every page at that block. Collections supply
contract addresses and items supply their metadata. A mirror writer can
provide this proof even when the NFT walker runs on another node.

Mainnet serves its last completed copy while a new proof retries. Its
mirror jobs with a chain-bound RPC cap retry delays at five minutes. After
ten minutes of RPC unavailability, a mainnet pass may read from the
configured graph without a pin to keep prices fresh under the existing
price freshness budget. Authentication errors and malformed RPC responses
use the same retry window. A wrong-chain result or a conflicting block hash
rejects the pass, and later RPC unavailability cannot override that result.
A graph proof error leaves the RPC outage clock as it was.
A replacement mainnet writer can finish from a persisted pin even without
an RPC. New mainnet passes on nodes without an RPC use the configured graph.
Testnet passes require their configured proof RPC.

A missing or mismatched page hash restarts the pass. An opaque transport or
GraphQL page error retries the same block. Two consecutive page read
failures can restart a pin once the pass is an hour old. A pass can keep a
progressing pin for one day.
The NFT walk requires a complete collections pass for its chain. Mainnet
accepts a completed legacy copy with neither a chain binding nor a pending
testnet pin. The testnet walk selects addresses from rows the verified pass
actually fetched. Rows retained from a graph-only source carry no proof.
An empty verified pass covers the chain's
fixed contracts. The Sepolia/Amoy pair omits the mainnet-only committee, collections, third-party registry and MANA transfer walks, even
when the mirror posture enables them and mainnet RPCs are available. The
separately keyed Ethereum Rentals histories keep their own endpoints.

A Sepolia catalogue whose mirrors are bound to the mainnet default URLs
can be rebound when it has a Sepolia LAND cursor. Check the intended database
and the URLs in `shop.mirror_state`, stop its catalogue writers, and
configure the Sepolia and Amoy graph and RPC sources. Run
`PGOPTIONS="-c rebind.confirm_testnet=yes" psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f tooling/migration/rebind-legacy-catalogue-to-testnet.sql`
on that database, then restart its writers. The command logs the rebind,
clears both descriptive mirrors and their publication, and records the
testnet pair in one transaction. A database with an existing pair binding,
NFT history, or other mirror sources refuses the operation. A catalogue
writer always refuses a conflicting pair on ordinary startup.

Marketplace NFT and NAME readers select the node’s chain pair from its
configuration. Walkers require complete, fresh, chain-bound folds and read
them alongside their rows in the page snapshot. A walking cursor may be
ahead of that fold. Authorization also checks for pending relevant events.
Non-walking nodes use their configured graph reader. A descriptive item or
collection mirror accepts legacy unbound copies and checks every recorded
chain binding against the pair selected by `ETH_NETWORK`. The Amoy address
book contains no LAND, Estate or NAME registry. Those filters on Amoy
return an empty page.

On testnet a catalogue item used to describe an owned NFT must carry its
own verified-row flag. Migration 0072 keeps the descriptive mirror copy
while restarting any testnet item pass. A complete pass from a writer
that sets the flag establishes reader readiness, including an empty pass.
Migration 0072 also requires the cursor's `marks_item_rows` flag for a pinned
mainnet items pass. Row provenance is recorded only by testnet writers.

Stop pre-0072 testnet mirror writers, apply 0072, and deploy the upgraded
mirror and index writers before enabling the walking readers. An old items
writer can store a page before it attempts to save its cursor. Newly
inserted items from that page lack row provenance. Its attempt to save a
pinned or chain-bound testnet cursor fails with
`mirror_state_verified_item_rows`. A complete pass by an upgraded writer
supplies the marked rows and completion marker. Until the required local
folds and verified item copy publish, walking Sepolia/Amoy NFT, NAME and
owner routes answer their source's unavailable envelope. A legacy database
bound to mainnet needs a separate testnet database or, for the eligible
legacy default mirrors, the rebind described above.

The testnet walks select the contract sets for the configured chain pair.

| Walk | Sepolia (11155111) | Amoy (80002) |
| --- | --- | --- |
| NFT | LAND and Estate, legacy Marketplace, DCLRegistrar and verified collections. Starts at 3,831,219. | Both legacy Marketplace contracts and verified collections. Starts at 5,706,656. |
| Sales events | ERC721Bid creation, acceptance and cancellation from 3,831,237. | Collection Issue and CollectionStore Bought from the walk start at 5,706,656. ERC721BidV2 events from 5,706,662. |
| Rentals | Rentals from 3,831,254. | No Rentals deployment. |
| Trade events | Off-chain Marketplace V1, V2 and V3, starting at 6,770,056. | Off-chain Marketplace V1, V2 and V3, starting at 12,490,079. |

Sepolia LAND authorization starts at the same LAND proxy deployment block
as the NFT walk. The historical estate repair below runs only on Ethereum
mainnet. See [the Sepolia LAND replay measurement](METRICS.md#sepolia-land-authorization-replay).

The testnet sales walk publishes raw events. Economic routes on testnet
keep their configured authority for sale prices, aggregates, tax, royalties
and historical settlement terms. The separate sales accounting publication
runs on mainnet.

On Amoy the sales projection reads BidV2 and prices CollectionStore mints
against Bought logs from the same store and transaction. Its venue check
seeds missing Amoy fees on an upgraded database. Step
`0071_shop_testnet_sale_and_trade_venues` withdraws
the old Sepolia trade publication once. Its worker rebuilds from the V1
deployment at block 6,770,056. V2 and V3 trade verdicts share the same
publication and answer the trade-events-index unavailable envelope during
catch-up. The migration fences the old owner. A quarantined legacy cursor
keeps its start and stays unpublished. After Revalidate, the walker proves
its stored checkpoint and schedules the V1 replay. Binaries without the V1
filter cannot claim this cursor after a rollback. Restart a V1-capable writer
to resume the Sepolia trade walk. A partial replay with a custom start keeps that
start and needs the matching configured override. A revalidation of V1 history
reuses its canonical checkpoint. Mainnet and Amoy trade histories keep
their existing publication.

`shop.land_data` stores the latest parcel Update and the latest valid estate
document. A malformed parcel Update clears the fields at its log position.
The Ethereum NFT walk reads estate names at creation and on update. After
an upgrade, a published cursor can already be past creations that the old
walk skipped.
Using spare log budget after publication, each pass reads one window of
`CreateEstate` from the Estate registry, starting at deployment block 6,236,547.
The `nft_estate_creations` row in `shop.worker_progress` records the last
repaired block, its hash, and the original cursor height. Each archive window
is checked against the published cursor and the hashes of its creation logs.
The marker also records the forward NFT checkpoint and the cursor's rewind
count. In its worker_progress arrays, key_ceiling[1] and [2] hold the
forward block and hash; key_position[1] and [2] hold the archive predecessor
hash and the rewind count. An upgraded writer moves both in its fenced cursor
transactions.

The repair intentionally writes shop.land_data even though land_authz also
stores estate documents. Existing estate and parcel readers consume the
published NFT projection from shop.land_data; using land_authz here would
require changing those readers and would leave the historical gap dependent
on an operator replay. The repair instead self-heals that projection after
publication without delaying ownership or profile reads.

Historical names keep their existing values until the final window rebuilds
the estate rows by block and log index, raising the nft cursor's `rebuilds`
in the same transaction (the explorer map's build watches it). Estate documents with valid empty
fields are stored as empty strings, including descriptions; rejected
documents do not clear the previous valid estate data. Estates with only
rejected documents then have no row. Ownership and profiles remain available
during the repair. A rewind removes orphaned events and shortens the repair
range before the walk resumes. If the rewind removes the remaining archive
windows, it reconciles the retained estates in its own fenced transaction.
Migration 0062 installs a reset trigger for the repair marker. It invalidates
the marker only when the Ethereum NFT cursor completes a full rebuild reset to
its start block; ordinary reorg rewinds preserve the repaired prefix and are
reconciled by the walker.

The default window is at most 10,000 blocks. The historical prefix is roughly
17 million blocks, so it takes at least about 1,700 successful repair passes;
archive retries and dense creation blocks can extend that time. A pass runs
one archive window only when its log budget has room, and uses the remaining
budget to cap extra per-creation block-header reads. The safety bracket still
uses the chain id and up to eight header/window reads, so a repair can exceed
the leftover log budget by that bounded amount. A provider may internally
split one eth_getLogs window into several RPC requests as well. Failed or
timed-out repair attempts are retried and omitted from the pass request count.

An operator can see completion when the marker's position equals its ceiling:
SELECT position, ceiling FROM shop.worker_progress
WHERE worker = 'nft_estate_creations' AND scope = 1;
The final registry replacement commits in the same transaction that reaches
equality. A missing marker means the next published pass must initialize or
reopen the repair.
The Ethereum sales walk read only `BidAccepted` from the ERC721Bid contract
before it also read `BidCreated` and `BidCancelled`, so an upgraded
published cursor can be past creations and cancellations it never stored.
The `ethereum_bid_history` row in `shop.worker_progress` repairs them as the
estate creations repair does: the same arrays and keys over the `sales`
cursor, one archive window of the two topics per published pass with spare
log budget, from deployment block 7,270,906 (marketplace-squid-core
85c6832e96e5459b37f0f315b8e384693684e12d, `start-blocks.ts`) up to the first
window the upgraded walk read. The forward walk and its folds go on
meanwhile. Sales accounting reads independently of the repair. A repaired
creation sits below every forward fold's `since`.
The last archive window therefore commits its events and a private
`shop.ethereum_bid_refold` checkpoint together. It leaves the public
`ethereum_bid_history` position below its ceiling. An empty non-mint
history can complete immediately.

After publication, the worker spends up to a 2 s budget on key pages. Each
transaction locks the Ethereum sales cursor, checks the published height,
owner, repair marker and rewind count, and reads current history for up to
256 (NFT contract, numeric token ID, bidder) keys. The bidder index orders
the pages through an upper key frozen when the last window arrived. The
upsert uses the forward fold's bid status, fingerprint and seller rules.
Committing releases the cursor and saves the last examined key, including
an acceptance-only key with no creation to project. On a full-page timeout
the worker halves the durable page size and retries from the same key.
If one key still times out, the worker increments
`catalyst_index_sales_repair_failures_total` for Ethereum sales and logs
the failure. Inspect the active checkpoint and the next key's query plan
for lock or index pressure. The next pass retries that key after recovery.
Normal forward folds continue to handle new events and competing bidders.

The last page raises the archive position to its ceiling and deletes the
private checkpoint in the same commit as its book writes. Readers require
that marker to explain the sales cursor and require publication of the
bid rows. An intervening same-height publication acknowledges rows but
cannot complete a partial history. A new owner resumes the saved page on
the canonical history. A sales rewind invalidates the page checkpoint
and the ordinary rewind fold restores the surviving bids before publication.

Operators can read `pages`, `page_size` and the last key from
`shop.ethereum_bid_refold` while completion is pending. The archive marker
is in `shop.worker_progress` under worker `ethereum_bid_history`, scope 1.
The supervisor serializes each projection's tasks. A batch adds time to
that pass's close. A lease-generation claim needs the same cursor lock
and a writer queued there can acquire it between pages. See the
[bid history completion measurement](METRICS.md#ethereum-bid-history-completion).

With `INDEX_METRICS_BIND` set, each index process reads these bounded cursor
tables once per minute. It samples the height, stored history mode, fold
publication and quarantine from `shop.chain_cursor` and the height, replay
mode and fold from `land_authz.index_cursor` for its configured registries
and network. A second read samples complete-pass times and page counts from
`shop.mirror_state` and `shop.trades_mirror` for the configured sources.
The sampler uses the index worker's existing pool and writes no rows.

**Ownership.** Each network has a supervisor job, `chain-walk-ethereum` and
`chain-walk-matic`, in the process that runs the indexes. It walks each
projection that process enables under the projection's own lease,
`<index job>-<network>` (`nft-index-matic`, `trade-events-index-matic`,
`rentals-index-ethereum`, `rentals-index-sepolia-ethereum`), so
processes with different projections enabled share a network. Each
projection keeps its own cadence and backoff, though one that reached the
target may join a due companion's shared walk ahead of its own turn, so
projections walking together go at the faster cadence. A process that runs no fleet
jobs (`FLEET_JOBS_ENABLED=false`) takes no lease and walks nothing.

The projections a supervisor holds that read the same endpoint and stand at
the same checkpoint (block, hash, whole history) walk their windows
together: each window is read once for all of them, and each projection
takes the logs its own filters take and commits them with its own cursor
advance, in its own fenced transaction, nft before sales. Each closes (folds
and publishes) on its own. A window read they share that fails sends each
back to its own checkpoint, alone, with what is left of its budget, and its
walk after that is alone too, on a whole budget. A read they all need first
(the chain id, the checkpoint's header, the head and the finalized block) is
tried again once after half a second; if it still fails, each one's attempt
fails and waits out its own backoff.

The supervisor claims a projection on the session that holds its lease. The
claim raises `owner_generation` in one bounded transaction
(`statement_timeout` 2 s, `lock_timeout` 1.5 s) and creates the row when
there is none. The supervisor keeps that generation for the lease
acquisition. A lost lease ends the projection's pass at once, even inside a
fold; transactions it had already committed stay, and the generation fences
any later one.

A transaction that writes the projection locks the cursor row
(`SELECT … FOR UPDATE`) and checks the generation, chain binding and
quarantine. On a mismatch the transaction rolls back. This covers:
- the window's rows with the cursor advance (which also requires the
  checkpoint it read, height and hash);
- a reorg rewind, and the withdrawal of a diverged checkpoint's publication;
- the nft backfill lane;
- each fold, including each trade-events digest batch;
- the fold record, the publish and its withdrawal.

NFT and sales writers lock the chain cursor before their projection
writes. A writer that also moves the notification producers' cursors
(a rewind, a rebuild, the nft lane) takes those locks first. A fenced
job drops its generation and claims again on its next pass while it
still holds the lease.

The NFT and legacy bid folds hold the chain cursor lock through commit or
rollback. Their 3,600 s `statement_timeout` applies to individual fold SQL
statements, so a rebuild spanning several statements can hold the lock
longer. A lease takeover's claim times out after 1.5 s waiting on the row
and can keep failing until the fold ends. Before publishing, the sales
ledger locks `collections`, `nft`, `sales` and `trade_events` cursors in
that order. It can block on a fold while holding earlier cursor locks,
which delays those walkers as well.

**Binding.** `chain_id` is the chain the history was read from, as the
source proved it at the claim. The walk checks the source's chain every
pass; a source of another chain fails that projection's pass alone, which
backs off on its own. A row from before the binding (`chain_id` NULL) is
adopted at the start of a pass, before any lane, rewind, fold or publish,
in two cases:
- it has no history yet;
- its stored last-block hash equals the source's hash at that height.

Adoption is a compare-and-set on the generation and the checkpoint.

**Quarantine.** A history that cannot be proven is set apart, with a
reason, and its publication withdrawn:
- a hash that differs;
- history with no stored hash;
- a binding to another chain.

A source that does not answer decides nothing: the pass fails and is
retried. A row in quarantine is not walked, rewound or published.

**Readiness.** Readers trust a projection only when all of these hold:
- the history is whole and `folded_block = last_block`;
- `folded_at` is within 30 minutes;
- it is bound to the chain the reader expects and is out of quarantine.

The walk stamps `folded_at` with the database's clock, and readers compare
it with their own. A `folded_at` up to 10 minutes ahead of the reader's clock
still counts.

The NFT and trade-events walks use the configured catalogue pair. NFT reader and
status readiness expect mainnet publications (1/137). The
Rentals histories have separate mainnet and Sepolia cursors. The other
walks expect chain 1 or 137. The readers of `trade_events` expect the chain the node
configures (`MARKETPLACE_INDEX_CHAIN_ID_*`): the Rust readers and the
notification producers pass it, and its verdict fragments in the listing
SQL read the chains the process serves (`catalog::served_chains`). The
transfer notices match the nft and trade-events indexes at the same
heights, so they run only when both read Polygon mainnet. The tips' global
cap evicts by the MANA index's newest block only while that cursor is bound
and out of quarantine.

**Reorgs.** Each window is read inside a bracket: the header at its end
(`to`) before and after its logs, and between them the header at the block
the window actually reached (an endpoint may narrow it) and the header at
the checkpoint it extends. The walk assumes an endpoint that answers from
one branch between two equal answers for the header at `to`. Under that
assumption, the reached block's hash names the branch the logs came from,
and the predecessor proves the window extends what was committed; a hash
cannot attest logs from an endpoint that mixes branches. The nft backfill
lanes read below the cursor, each read bracketed by the cursor block's
header, which must stay its stored hash; each lane window's closing read
opens the next. A window that extends a hashed checkpoint costs one header
read more for its predecessor, and N lane windows in a pass cost N + 1
header reads besides the pass's own check of the cursor block.

Each advance records the block it reached, with its hash and time, in
`shop.chain_checkpoint`, keeping the newest 64 per projection: per
committed window, one delete of the points past the checkpoint it extends,
one upsert and one delete below the newest 64; a few hundred rows in all,
read only once a reorg is seen.

A pass checks the cursor block's hash first. When it differs, or when a
window's predecessor or a lane's bracket stands still on another branch
than the stored hash, the publication is withdrawn at once, in a fenced
transaction of its own on that exact checkpoint, and `diverged_at` is set;
the rows, the recovery points and the notification cursors stay. Readers
that use a cursor's height without its publication skip a diverged one, in
the statement that reads its rows: the sales fold infers no seller from the
nft walk's transfers, and the tips' global cap evicts no other sender's
claim against the MANA index. The rewind clears `diverged_at`; when the
chain flipped back before any rewind, the next pass that finds the cursor
block on its stored hash clears it. The pass then reads the headers
of the recovery points below the cursor, newest first and outside any
transaction, and rewinds to the newest one still on the chain, keeping its
hash and time. With none recorded, or every one compared and none on the
chain, it rewinds to `start_block - 1`. A header read that fails rewinds
nothing, and the next pass searches again. The search's reads count in the
pass, but its budget does not cut them. A shared walk never searches: a
member that diverged withdraws and recovers in a pass alone, which runs
under no member deadline, and walks with others again once its checkpoint
matches theirs.

One transaction rewinds the projection and prunes recovery points past
the retained block. It plans the notification replay before cleanup.
For NFT and sales, it moves the notification cursors, then locks and
checks the chain cursor before cleaning up projection rows. Other
indexes run their cleanup before moving the notification cursors and
checking the owner. The cursor moves from the checkpoint the recovery
read. The next fold rebuilds the projection.

A sales fold may have inferred a bid's seller from an nft transfer before
the nft walk saw the fork. So the nft walk's rewind on every network (also a
rebuild) records its point in `shop.bid_seller_recheck`, in the rewind's
transaction, with the deletion of the transfers past it: a fold that reads
the row also reads the rewound transfers. The next bids fold reads those
rows, infers again the seller of every bid created past the lowest point (a
seller a sale event names stays), then deletes the rows it read; a row
recorded meanwhile waits for the next fold. The table holds one row per nft
rewind until a sales fold runs. After a rebuild the point is the start, so
every seller inferred from a transfer is unset and comes back as the nft
walk passes its bid again. The bid book of `/v1/bids` (see "Polygon legacy
bids") reads a pending row too: it sets aside the stored seller of a bid
the next fold will infer again and reads it from the rewound log, as that
fold will.

A database that gains the table starts with no recovery points. A search
reads only the points below the cursor, and the first advance's point is
the cursor itself, so a reorg seen before the second advance rewinds to the
start, as after a bootstrap or a rebuild. The history it holds is trusted
as found: the bracket certifies what is walked from then on, not rows
already written. Each advance also drops the points past the checkpoint it
extends, which no proven prefix holds.

**Operator procedures.** Run each as one statement. Both raise the
generation, which fences the current owner's writes in flight; its next
pass claims the projection again and acts.

- *Revalidate*, after a wrong endpoint was fixed. The history is kept and
  the next pass proves it again:

  ```sql
  UPDATE shop.chain_cursor SET quarantined_at = NULL, quarantine_reason = NULL, chain_id = NULL,
         owner_generation = owner_generation + 1
   WHERE indexer = '<indexer>' AND network = '<network>' AND quarantined_at IS NOT NULL;
  ```

- *Rebuild*, a history that cannot be proven. The publication is withdrawn
  at once. In one transaction, the owner's next pass:
  1. plans the notification producers' replay from the state before the
     cleanup;
  2. rewinds the notification cursors, then locks and checks the chain cursor.
     The cleanup down to `start_block - 1` runs after that chain cursor
     lock for NFT and sales, and before it for other indexes;
  3. restarts the cursor there, bound to the chain it proved and out of
     quarantine, and drops the projection's recovery points.

  It then walks and folds again; the other network and the other
  projections are untouched. Trade events also drop their derived verdict
  rows, so every digest is settled again from the stored trades (see "Shop
  trade verdicts").

  A rebuild keeps the projection's chain and start block. It is refused in
  three cases: the cursor's history is from another chain; it starts at
  another block than this node's walk; or it has no binding and its
  checkpoint hash is not the source's at that height. Then the cursor stays
  in quarantine with the reason, and nothing is deleted, not even the
  notification producers' positions. A source that does not answer decides
  nothing. A database for another chain begins empty:

  ```sql
  UPDATE shop.chain_cursor SET rebuild_requested_at = timezone('UTC', now()),
         folded_block = NULL, folded_at = NULL, owner_generation = owner_generation + 1
   WHERE indexer = '<indexer>' AND network = '<network>';
  ```

- *Rebuild a quarantined legacy Sepolia trade cursor*. Use this when the
  legacy V2-start cursor was quarantined and Revalidate cannot prove its
  checkpoint. Confirm from the deployment configuration that this database
  holds the Sepolia trade history, especially if Revalidate cleared its
  chain binding. The script requires a Sepolia LAND cursor and checks any
  existing catalogue pair binding. Stop its trade writer and use the Sepolia RPC and default
  V1 start for the replacement. Run
  `PGOPTIONS="-c rebuild.confirm_sepolia=yes" psql "$DATABASE_URL" -v ON_ERROR_STOP=1 -f tooling/migration/rebuild-quarantined-legacy-sepolia-trades.sql`
  on that database, then restart the writer. The statement only schedules
  the replay and fences the prior owner. The confirmation supplies the
  chain binding in place of proving the old checkpoint. Confirming the
  wrong database can delete its trade history. The new writer checks its
  RPC chain, clears the old trade log and verdicts in its rebuild
  transaction, and restarts at block 6,770,056. If the writer refuses the
  scheduled rebuild, check `quarantine_reason`, correct the writer's chain
  and start configuration, and request a standard rebuild as above for
  `trade_events` on `ethereum`. The legacy script only matches the original
  V2 start. The publication stays withdrawn until the replacement fold
  completes.

**Deploys.** A binary from before step `0054_shop_chain_cursor_ownership`
does not check `owner_generation`, and one from before the per-network
supervisors takes leases named after the index alone (`nft-index`), which do
not exclude the new ones. Stop the process that runs the indexes
(`catalyst index`) before starting a newer one, and before rolling back. A
deployment that runs the index process as one replica replaced with the
`Recreate` strategy already does this. A binary from before
`shop.chain_checkpoint` neither records nor drops recovery points, and its
rewinds and walks can leave a point whose hash names a branch other than
the rows below it. After running one, and before a newer binary starts
again, clear them: `DELETE FROM shop.chain_checkpoint;`. (A newer binary's
advance drops only the points past the checkpoint it extends, which does not
cover a point below the cursor.) Such a binary also leaves `diverged_at` as
it finds it; the newer binary's next pass that finds the cursor block on its
stored hash clears it.

**Rolling back the legacy order writer.** When possible, wait for the
legacy rebuild to reach `cleanup` or finish and for `shop.projection_write`
to acknowledge the completed book before rolling back. An earlier writer
can publish NFT ownership during an open
reconciliation, but the schema keeps the partial legacy book pending.

If you must roll back with reconciliation open, stop the index processes
on that database and wait for their transactions to end. With the writers
stopped, use the administrative connection to run the transaction below
for the affected network. For Ethereum, replace both occurrences of
`matic` with `ethereum`.

```sql
BEGIN;
SELECT 1 FROM shop.chain_cursor
WHERE indexer = 'nft' AND network = 'matic' FOR UPDATE;

WITH abandoned AS (
    UPDATE shop.legacy_order_rebuild
    SET phase = 'cleanup', applying = false
    WHERE network = 'matic' AND applying AND phase <> 'cleanup'
    RETURNING network
)
UPDATE shop.legacy_order_cursor AS book
SET through_hash = NULL
FROM abandoned WHERE book.network = abandoned.network;
COMMIT;
```

This retires the unfinished build and invalidates the book's marker in
the same transaction. A missing marker already withholds the book. Leave
`shop.projection_write` and the live order rows for the writer. A
same-height acknowledgement alone cannot make the invalidated book
readable. Start the previous writer with a legacy order fold. Its next
fold clears and refolds the full affected book because the marker no
longer stands. The legacy routes return `503 nft-index` until that fold
publishes, and the older whole-book fold can also delay NFT publication.
When the current writer resumes, it cleans up the retired shadow rows
and apply journal in bounded steps.

The schema migration object pass adds the Ethereum NFT cursor's estate
repair trigger. It clears the marker when a writer completes a requested
rebuild by resetting the cursor to its start. During a reorg the upgraded
writer shortens the archived prefix and records the new rewind count.
An older writer can advance past missing creations, or rewind and replay
to the very same height and hash. On upgrade, a checkpoint or rewind-count
mismatch automatically reopens the historical prefix through that tip.

## Shop trade verdicts

Workload: each trade-events fold, every pass of the walk on each network.
It first settles the V3 digests, then folds every touched trade into
`shop.trade_chain_state`. Every route over `shop.trades` reads the verdicts.

A V3 marketplace keys a cancellation on the trade's EIP-712 digest.
`shop.trades.trade_digest` stores the digest the signature was verified
over: `POST /v1/trades` writes it, and the marketplace-server import copies
upstream's. The mirror cannot copy it, because upstream's API does not
expose it.

`/v1/cancelled-trades` scopes the read to the authenticated signer. It
uses the published trade-event heights to find the first contract signature
index bump past each trade's signed index. The counters immediately before
that event and the earlier uses and cancellations establish whether the bump
cancelled the trade. The same snapshot filters out expired trades, assets
the signer cannot re-list or bid on, and newer signatures for the same asset
on venues the bump did not reach. LAND and estate eligibility uses the
matching published LAND authorization fold.

The digest step selects at most 2,000 V3 trades of the network per
statement: those without a verdict row, and those whose row has no digest
and no failure newer than 10 minutes. For each trade it takes the stored
digest when the signature recovers the signer over it. Otherwise it rebuilds
the digest from the row on the same condition. A trade that gains a digest
is refolded (`folded_block = -1`). A trade that cannot get one is marked
`digest_failed_at`.

Invariants:

- A digest in `trade_chain_state` recovers the trade's signer. A verified
  digest is never overwritten (`WHERE digest IS NULL`).
- `digest_failed_at` is set only while `digest` is NULL (a CHECK). A database
  error during the step aborts the fold and marks nothing.
- Each statement's trades leave the candidate set, with a digest or a failure
  newer than the backoff, so the step's loop ends. A permanent failure costs
  one rebuild per trade every 10 minutes.
- The open-listing reads (`unified_trades`, `/v1/bids`) list a trade only
  while its network's trade-events cursor holds a publish
  (`chain_walk::published_sql_on`: a fold published within 30 minutes; a
  pass in progress keeps the previous publish), in the same statement. A
  trade that is sold, cancelled or marked is not listed. A marked trade
  still counts in the duplicate-listing refusal: it may still execute, or
  be verified later. The routes that list, price or report
  the status of trades refuse with the `trade-events-index` envelope until
  the index is current on both networks. `/v1/trades` and
  `/v1/trades/{id}` serve the stored records, which carry no status, so
  they wait for the trades mirror only.

## Shop open-trade listing legs

Workload: every catalogue, nfts, orders and land-map read builds
`unified_trades` (`catalog::unified_trades_cte_for_listing`). Verifying every
open trade on each read probed `shop.nft` and `shop.nft_event` once per NFT
order: 50 k to 200 k pages per read, and a cold cache passed the 10 s bound.
The listing legs take those probes off the read.

**`shop.trade_listing_legs`** has one row per (trade, sent leg, received leg)
that the listing join produces and that passes its static clauses.
- It carries the trade's and the legs' columns as the join projects them:
  `network` in the trade's own spelling, and `network_key`, its lower case,
  for every match.
- For an NFT order off the LAND branch, it carries a copy of its token's
  `shop.nft` facts: whether the row exists, the owner and the transferred block.
- It stores no decision. Expired and future-effective legs stay.

A read evaluates the same predicate fragments over these rows. Everything
else is read live on the read's snapshot:
- `trade_chain_state`, the trade-events cursor and the trade tail
  (`listable_on_chain_sql`);
- cancellations;
- the NFT cursor;
- the NFT tail, read once per network, with the per-token proof on a network
  over the tail limit;
- `nft_contract` refold and backfill debt;
- the catalogue (items, collections, testnet flags);
- LAND (`land_authz`).

**`shop.trade_listing_dirty`** is the journal. Statement triggers on
`shop.trades`, `shop.trade_assets` and its detail tables, and `shop.nft`
write it in the writer's own transaction, whichever binary writes, under
identities the writer knows itself:
- a trade's own write journals its id and network, both sides of a move,
  only for `ethereum` and `matic` (the networks a drain consumes);
- a leg's write journals its old and new trade, and a detail row's its old
  and new leg, on both networks;
- raw `shop.nft` keys: an update compares OLD and NEW by key, so a moved row
  journals both keys, and a change of owner or transferred block journals
  its key; other columns journal nothing;
- a `rebuild`: of both networks on an offline `TRUNCATE` (an online one is
  refused), or of a statement's networks when it changes more than 10,000
  rows. Each trigger counts its rows first, so a bulk write never builds its
  keys.

**`shop.trade_listing_state`** has one row per network: the predicate version
and served chain its legs were built for, when (`built_at`), and the last
pass of the drain that built them (`drained_at`), each at the clock of its
statement.

The drain is the fleet-wide leased job `trade-listing-legs`, every second
(`trade_listing::drain_due`). A network whose drain fails waits a minute on
its own while the other drains on time. A pass in which every network it
ran failed is reported as failed; while every network is waiting, the next
pass waits for the first to become eligible before it reads anything, so a
shared outage completes no pass and polls nothing until a network may run
(`trade_listing::job_pass`). A wait cut short by shutdown or a lost lease
ends that pass as failed: it drained nothing. It runs where the index jobs run
(`spawn_index_jobs`), and that process installs the same served chains as
the readers (`catalog::install_served_chains`), so the legs record the
chain the readers require; a deployment without that role has no consumer,
which the journal-depth metric below shows. Per network, each on its own:
1. In a READ COMMITTED transaction (set first, whatever the pool's
   default), it takes the network's advisory lock and reads the state. While
   a newer predicate version's drain has passed in the last ten minutes, it
   stands down and consumes nothing; past that (a rollback), it takes the
   network over.
2. It consumes the journal with one `DELETE … RETURNING`, from which
   PostgreSQL returns the count, whether a `rebuild` is owed, and the keys
   only of an incremental batch within 10,000 entries.
3. That batch alone decides the mode. A `rebuild` entry, more than 10,000
   entries, or a state row of another version or chain rebuilds the network,
   which is also the first build; a rebuild owed again within five minutes
   of the last one by the same version is deferred instead: nothing is
   consumed (the entries stay and the network reads live) and only the
   pass's `drained_at` is recorded, so a bulk write never rebuilds it back
   to back. Otherwise it recomputes the trades the batch names, restricted to
   the network: delete, then insert from the source. The readers map
   entries to trades with the same statement.
4. Each later statement sees a snapshot no older than the batch's. An entry
   committed after it stays visible for readers and for the next drain.
5. A failure rolls the drain back, the consumed entries included. A
   committed rebuild is followed by `ANALYZE shop.trade_listing_legs`; a
   failed `ANALYZE` is logged and leaves the rebuild counted.

Metrics: `catalyst_trade_listing_owed_entries` (gauge, per network, up to
10,001), `catalyst_trade_listing_drain_seconds` (histogram),
`catalyst_trade_listing_rebuilds_total`,
`catalyst_trade_listing_rebuilds_deferred_total` and
`catalyst_trade_listing_drain_failures_total` (counters, per network),
declared in the index process's registry.

A read is one statement with three disjoint parts:
- **(A)** the legs of each network whose legs serve: built by this version
  for the served chain, no `rebuild` visible, at most 10,000 entries owed. It
  leaves out the (network, trade) pairs the journal names, mapping journaled
  keys to trades on the read's snapshot.
- **(B)** those pairs, read live.
- **(C)** the networks whose legs don't serve, read live. A one-time filter
  skips it when every network serves.

Reads use the legs only with `TRADE_LISTING_LEGS_READS` on (`on`, `true`,
`yes` or `1`, any case; read once at startup). It is off by default: the
item-keyed feeds' plans over the three parts are not yet within their
bounds. Off, every read takes today's live path; the drain keeps the legs
either way.

Upgrade and rollback:
- The object pass creates the three tables, the functions and the triggers
  on an existing database; no migration step. Creating the triggers locks
  `shop.trades`, `shop.trade_assets*` and `shop.nft` briefly, so it belongs
  in a release window. The first drain rebuilds both networks.
- A rollback to a binary without the drain leaves the triggers journaling
  with no consumer. That binary can't publish the drain's metrics, so check
  the journal directly, bounded:
  `SELECT count(*) FROM (SELECT 1 FROM shop.trade_listing_dirty WHERE network = 'matic' LIMIT 10001) d`
  (and `'ethereum'`). A count that keeps growing between checks means no
  drain runs. Reads stay correct, since past 10,000 entries a network reads
  live. Recover by deploying a binary with the drain, or by dropping the
  triggers in a reviewed release.
- The metrics come from the drain itself. An absent
  `catalyst_trade_listing_owed_entries` means no process runs the drain
  (no index role, or a binary without it); a value that stops changing
  while the journal grows means the drain is failing or stuck (its errors
  are logged and counted in `catalyst_trade_listing_drain_failures_total`).
  Either way the direct check above is the authority.
- A rollback past a predicate-version bump: the older drain stands down while
  the newer one passes, and takes the networks over ten minutes after its
  last pass.

Invariants:

- For a trade on a serving network, if the journal visible to a read names
  neither the trade nor its sent token's key, its legs equal the build from
  the source on that read's snapshot. Every source change is journaled in its
  own transaction; drains are serialized and recompute after consuming; keys
  map to trades on the drain's and the read's own snapshots.
- The copied transferred block and the live `trade_chain_state.folded_block`
  are judged against the published cursor on the read's snapshot. A fold
  committed and not yet published keeps its rows out, as the live read does.
- Purchases and authorizations never read the legs: they verify the
  requested trade live.

## Curation committee

Every builder decision only the committee could grant (`builder::access`:
the committee's listings, another wallet's collections and items, draft
reads, curation writes, forum replies), `GET /v1/committee` and the curation
console's committee list read the current members of the curation committee
from the Polygon collections subgraph (`MATIC_COLLECTIONS_SUBGRAPH_URL`, else
the builder's network's on Decentraland's subgraph worker; the accounts it
marks `isCommitteeMember`), not from a table.
`BUILDER_ADMIN_ADDRESSES` grants no committee role (its wallets' signed
requests, like the curation console's bearer, open only the operator's item
status routes and `GET /v1/collections/curation`). A curation write reads the
committee again inside its transaction, after its row locks: a curator the
committee admitted must still be a member (403 otherwise), and so must the
assignee it names, which is the body being refused rather than the signer
(400).

Shop's mainnet `committee` index (`MARKETPLACE_COMMITTEE_INDEX_ENABLED`) walks
the two Committee contracts' `MemberSet` logs from the first one's deployment
into `shop.committee_event` over the `TRADE_RPC_URLS` 137 entry, else on
mainnet `RPC_ENDPOINT_POLYGON`, once the endpoint answers chain id 137 (tens of
rows, appended with the cursor advance in `shop.chain_cursor`, deleted past a
reorg rewind). The testnet pair schedules no committee walk. When Polygon is in
scope, including the default two-network request, `GET /v1/accounts` returns
HTTP 503 `committee-index` if its committee gate is disabled or lacks a fresh
fold covering the published sales block. The page includes every indexed
member through that block, including former members. The builder reads neither table for the committee.

## Third-party registry

The Polygon registry walk uses the `third_party_registry` cursor on `matic`
and appends one version to
`shop.third_party_registry_event` per registry event that changes a known
provider. The state holds the event's provider metadata, linked contracts,
approval, root, resolver, managers and slot counts. A consumption event also
holds its message hash, quantity, signer and curator. Block time and position
identify when the receipt was recorded. Exact decimal strings preserve the
contract's 256-bit counts.

The registry has a small provider catalogue and far more reads than writes.
The primary key supports rewind by block and the provider version index
supports the previous state lookup on write and the latest state lookup on
read. Each version and its receipt commit with the cursor advance. A rewind
deletes the affected suffix, so prior provider state is already available
at the remaining event positions. No TypeScript import writes this table.

Provider queries read the latest state per provider at or below the same
statement's published block. Only then do they filter approval or manager
membership. Rows from a partial, stale, diverged, quarantined or wrong-chain
publication cannot be served. An empty result from a current publication
means there are no matching providers. The reader
(`services/catalyst/chain-index/src/third_party_index.rs`) also returns a
provider's receipts with a given message hash at the published block, under
the same publication rule; the builder reads through it (see "Builder third
parties workload"). The index exposes on-chain slot
availability as the maximum less consumed slots. Publish reservations and
submission state still belong to the service that processes the submission.

`GET /lambdas/third-party-integrations` lists approved providers.
`GET /lambdas/third-party-integrations/providers/{id}` reads one
provider and includes its decimal slot counters, including for an unapproved
provider. Both routes use the API reader's served chain from `ETH_NETWORK`
to select the native Polygon registry on chain 137. Without a configured
registry subgraph, a disabled index, unavailable publication or database
query error returns `503 third-party-registry-index` with `Retry-After: 60`.
A configured `THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL` can serve either read
when native data is unavailable. The by-ID route asks the subgraph for the
requested ID and calculates available slots from its two unsigned decimal
counters. A failed read or invalid counter from the subgraph returns 502.
The native response reports the registry's approval flag. The fallback
reports the subgraph's `isApproved` field, which is false on provider
creation while the root is empty.
[Subgraph provider mapping](https://github.com/decentraland/tpr-graph/blob/53b3e068b02a9f26031c904c8b5821c80b8684e7/src/modules/ThirdParty/index.ts).

A current registry with no approved providers returns `200 {"data":[]}` on
the list. A registry with no matching ID returns 404 on the by-ID route.
Sepolia/Amoy uses the same empty and missing responses when no registry
subgraph is configured.

## Collections index

The Polygon `collections` walk (`MARKETPLACE_COLLECTIONS_INDEX_ENABLED`, enabled
in the mirror posture) reads the `TRADE_RPC_URLS` 137 entry. It walks two kinds
of log from the first factory's start block (15,202,000), on the shared
`shop.chain_cursor` (see "Market chain index cursors"):
- the collection factories' `ProxyCreated`;
- the events of every collection the factories created.

Those events are the items added, rescued and edited, the mints (`Issue`),
the global and item minters and managers, approval, editability,
completion, creatorship and ownership. The walk keeps them in
`shop.collection_event`, appended with each window's cursor advance and
deleted past a rewind. A process projects the log into `shop.collections`
and `shop.items` for the networks in `MARKETPLACE_COLLECTIONS_INDEX_OWNS`
(see "Projection"). The collections and items mirrors may still write
another network. A publication covers the fold through `folded_block`.
Account inventory and creator rankings require the Polygon log
publication. Creatorship transitions are indexed by contract and by both
wallet roles.

**Workload.** Polygon holds about 6,200 collections, 12,000 items and 5.3
million mints, so the log is about 5.3 million rows, nearly all `issue`.
Averaged since the first factory (2021), that is about 3,000 mints a day.
Every mint is kept: an item's supply and its minters' allowances are exact
only from them. Measured on Postgres 17 with one million rows shaped like
the walk's `issue` rows, a row takes 174 bytes in the table and 41 in the
primary key. 5.3 million rows therefore take about 1.1 GB. A window writes its rows
in batches of 1,000 inside the cursor's transaction. The primary key
(network, block, log index) serves the rewind's range delete. The partial
index on `proxy_created` lists the walked collections for the address
filter and the creation reads.

**Address filter.** A window's filter is fixed before its logs are read. A
collection created inside a window emits its `initialize` events right after
the factory's `ProxyCreated`, in the same transaction, so the walked
`ProxyCreated` logs cannot supply the filter for that window.

The filter takes the factories' own lists instead: `collectionsSize()` and
`collections(i)`, read by the gate before each attempt into
`shop.collection_hint`, one row per address, about 6,200 rows that only
grow. That is a superset of what any window can create. A factory's
collections enter the filter from the block the factory was deployed. Each
index is read once at the finalized block and marked final; the indexes
past it are read at the latest block at every refresh until the finalized
block reaches them, so the filter already takes a collection the walk can
reach. A provisional address that a reorg replaced stays as a hint the
filter takes in vain, and the address read at the finalized block is added
beside it. Once every list is final up to the finalized block, a refresh
costs the four `collectionsSize()` reads.

A refresh reads at most 1,000 indexes, in chunks of 200 kept as soon as
they are read. Both lists' indexes below their finalized sizes come first,
and the provisional ones get what is left. While those final indexes are
not read whole, the attempt waits for the next interval; a fresh node's
lists take about seven attempts. Provisional indexes the budget leaves
unread never hold an attempt back; a window that walks one of their
collections still fails.

A size past 1,000,000 fails the refresh before any index is read. The
indexes to read are found from the stored rows, so a refresh's work is
bounded by the table and the budget whatever an endpoint answers. If any
index does not answer, the refresh fails the attempt, so no window walks on
a list that was not read whole. A JSON-RPC batch the endpoint refuses, or
answers only in part (geth answers a batch past its limit with one error),
is halved and sent again; a single call it refuses as a batch goes as a
plain request, and an endpoint that answers batches with nothing gets single
calls. Holes are counted below the finalized size the endpoint answers, so a
final row stored past it does not hide one. A window that walks a `ProxyCreated` of an address outside its
filter fails before it commits, and the next attempt reads the lists again.
Every pass reads the hints from the table again, alone or shared. A
hint is only a filter: a collection exists for the index once its
`ProxyCreated` is walked. The gate first checks that the endpoint serves
chain 137.

**Creation state.** `initialize` sets a collection's name, symbol, creator,
approval and editability without an event. The gate reads them once per
walked collection into `shop.collection_seed`:
- only collections whose `ProxyCreated` the walk has walked, oldest first;
- at most 500 collections per attempt, ten JSON-RPC batches of 100 calls
  for each 200 collections;
- at the walk's own cursor block, named by the hash the walk stored for it
  (EIP-1898 `{"blockHash", "requireCanonical": true}`), recorded in
  `read_block` and `read_hash`.

The cursor and the walk's owner generation and epoch are read in one
snapshot, and the write checks under the reads lock that they did not move.
So a read is of the walked branch whatever any header says, and it is
written proven (`verified`). A rewind below it deletes it in the cursor's
own transaction. An endpoint that no longer holds that block canonical, or
does not serve its state, refuses the read; a read that fails is logged and
does not stop the walk, and the collection waits for a later attempt.

Whatever folds the log takes a value from the last walked event that sets
it. It takes a creation read only when it is verified, no event sets the
value, and `read_block` is at or below the block it folds to; then the value
has not changed since creation. Rows written before reads were proven (no
hash) are never taken, and the collection's first proven read replaces
them.

**Committee curations.** The collections subgraph records a `Curation` when
a committee transaction approves or rejects a collection, and the Builder's
curation queue shows each collection's newest one (#2806). The log alone
does not name the curator, so `shop.collection_event_tx` keeps a row for
each Polygon `SetApproved` and `RescueItem` event: its transaction's hash
and index in the block, whether it is resolved, the curator and the read
attempts. A rewind removes the row with its event through a foreign key.

The curator follows the subgraph's rule:
- the transaction's input must start with a committee call: `forwardMetaTx`,
  `sponsoredCallV2`, `manageCollection` or `executeMetaTransaction`;
- `manageCollection` names its sender (`from`);
- any other call names the meta-transaction's signer, the 20 bytes 32 hex
  digits after the first `0c53c51c` in the input.

The gate reads the rule strictly (`curations::committee_call`). An event
is settled only when that is proven:
- a committee call naming a curator resolves it with that curator;
- a well-formed transaction that calls no committee function resolves it
  with no curator (NULL), so it is no curation.

Either way the row is marked `strict`. Anything else settles nothing: the row
stays unresolved and its collection reads unknown. That covers a committee
call the rule names no curator for (the input too short for the signer),
and an answer that is not well-formed (an envelope without a result, no
hash or a hash that is no transaction hash, or a sender or input that is
not hex of the right shape). The row is deferred on its own backoff,
like a failed read. Its `reason` (`undecodable`, `malformed`, `other_tx`,
`no_tx` or `rpc`) says why, and `/v1/indexes` counts each. The other events
of the transaction are resolved with it only when it settles.

**Rows resolved before the strict rule.** Older binaries stored both "calls
no committee function" and "a committee call the rule cannot read" as a NULL
curator, and an existing row cannot tell the two apart. Such a row (resolved,
NULL, not `strict`) reads as unknown until the gate checks it again:
- **How.** A step of the gate, before the resolution, reads each one's
  transaction by its stored position through the walk's RPC, with the
  resolver's pacing, and checks it against its hash.
- **Outcomes.** A transaction that calls no committee function keeps the
  row and marks it `strict`. Anything else returns the row to unresolved, so
  the resolver reads it under the strict rule: a committee call, with a
  curator or without one, an answer not well-formed, or another transaction
  or none at the position (the index is then forgotten and found again in
  the logs). A failed request leaves the row unchecked and backs it off, so
  the next attempt reads the rows behind it.
- **Siblings.** The transaction's other unchecked rows at its position are
  read with it: the selection takes them, each with its version, and each
  takes the verdict through its own write. Every write, theirs included,
  requires the row's position, hash and version as read; a row written since
  (a rewind, a replacement) is left alone and read again.
- **Fenced and idempotent.** Every write requires the row as it was read. A
  checked row is `strict` or unresolved, so it is never read again, and a
  restart goes on with the rows left.
- **Its share of the gate.** The check takes a third of the curation budget.
  Its work is positions, one read each: it picks up to 100 due positions
  (half the resolver's page), the least tried first, then the oldest, by
  their first due row, and adds the other unchecked rows at each, due or
  not, for the fence. A due row another writer holds is not picked while it
  is held (`SKIP LOCKED`). An attempt holds 200 rows at most: the rows picked
  come first, then their positions' other due rows (a row another writer
  holds among them), then rows waiting their retry, so no other row pushes a
  picked one out, and a position with more due rows than that is taken
  alone, up to it. Rows past the bound wait for a later attempt and are
  logged at info. It reads 10 positions per chunk. The share bounds it whole:
  - its requests stop a quarter of the share before its end, each waiting a
    quarter of the share at most, so a stalled batch and a stalled request
    still leave time for the requests after them and for the save;
  - every transaction's lock and statement waits end with the share, and the
    step is cut there.

  The resolver then reads with the rest, and reads the events never tried
  first (a returned row counts one attempt). So no number of old rows, no
  stalled position and no lock on one holds new events back.
- **Rolling deploys.** A binary without the rule never marks a row, so the
  rows it resolves get checked too. A returned row keeps its `attempts` (one
  at least), and one an immediate read cannot settle (`undecodable`,
  `malformed`) waits its backoff, so a row an older binary resolves again
  comes back on that backoff. The counts below can still count such a row
  more than once while two versions run.
- **After the deploy.** `unknownCollections` rises at once: every collection
  with an unchecked row reads unknown until the check reaches it, and falls
  as the check goes. Nothing reads the native curations in production before
  step B, but an alert on that count should expect the jump.
- **Rows that stay unknown.** A committee call the rule names no curator for
  stays unresolved for good, read again on its backoff (6 hours at most),
  and keeps `complete()` false: the native read must answer unknown for its
  collection, and the repair writes no row over an existing one. Step B needs
  an operator decision for each such row (`reasons.undecodable` in
  `/v1/indexes` counts them) before it can go ahead.
- **Counts.** `shop.curation_recheck` keeps the step's counts across
  restarts, raised with the rows: `checked`, `kept`, `flipped`, and
  `unclassifiable` (flipped on an answer not well-formed, another
  transaction or none). Each attempt that does something logs them at info.

**Where the rows come from.** The walk writes them, with the events it
inserts, each carrying the hash of the log it read the event from: the walked
branch's own evidence. The only other writer is the repair below, which
writes a row, already resolved, only where the subgraph and the walk's RPC
agree on an event's log and transaction. Otherwise nothing supplies a hash:
- An event stored before the table existed has no row until the repair
  confirms it.
- So does an event a walk found already stored at its position (another
  write's), or a log without a hash.

**Repairing pre-upgrade curations** (`market::curation_attestation`). Nothing
stored names the block the walk saw for an event stored before the table, so a
step of the gate (after the creation reads, before the resolution) takes the
evidence from two independent stacks and writes a row only where they agree.
It assumes that the configured collections subgraph is an independent,
correctly indexed view of the same Polygon deployment.
- **Attest.** The subgraph's `Curation` names the transaction and the curator.
  - Every page and its `_meta` are read at one finalized block the walk
    retained: the newest `shop.chain_checkpoint` of the collections walk the
    subgraph serves, at or below the finalized block and at or above every
    candidate.
    - The newest is tried first, one subgraph read when it is served.
    - A refusal (a GraphQL error, or another block) lowers `pin_below` on the
      scan's row, so the search goes on under it, in that attempt or the
      next. The subgraph's own indexed block then lowers it past every
      checkpoint the subgraph hasn't reached.
    - A subgraph that fails to answer fails the attempt instead.
    - An attempt makes four such reads at most, and the search starts again
      from the newest once nothing covering is left under the mark.
  - They come from one deployment, with no indexing errors and no GraphQL
    errors. A pin keeps only a deployment id the subgraph could name (1 to
    100 letters and digits, as an IPFS CID). The scan is kept in
    `shop.curation_attestation`; its position there is only a scheduling
    hint.
  - A curation matches a candidate with no row by collection, log index and
    block time. Its id, hash field and approval must agree with the event.
  - Only candidates at or below the pin are the scan's. An attempt reads
    the candidates and the walk on one snapshot, and pins only on that
    walk. A scan pinned above the finalized height an attempt is given
    waits for that attempt.
- **Covered by the whole view.** A scan's candidates are those owed when it
  was pinned, at or below its block, as they were then: their checked
  identities are kept with the pin (`shop.curation_attestation_covered`).
  Before an attempt reads any page, it drops the coverage of each candidate
  it does not owe as pinned: resolved, out of the candidates rule for now
  (an earlier rescue of its item, say), changed, or gone. Coverage only
  shrinks, so every page the scan reads is matched against each candidate
  still covered, and only for these can it tell a unique curation, or
  none. Every write for an event (its row, a negative's included, a
  dispute, a deferral, its staging, its kept log) requires the scan's
  coverage of it, as it was judged (its pinned checked identity), in the
  same statement, so an event replaced during a read gets nothing from the
  old scan: the replacement's coverage went with the old event. Coverage is
  per checked identity as judged, not the stored event's fields at the
  moment of a write: an event changed in place after an attempt drops
  coverage is caught by the next attempt's drop. The row and the kept log
  also require the stored event to be the one judged; nothing in production
  changes an event in place. An event the walk
  stores, changes or drops out of the rule during a scan may have its
  curation on a page read without it: whether before its curation's page,
  after it, or after the last page but before the negatives, that scan
  neither stages, confirms nor checks it as a negative, so it is never
  disputed for a curation the scan read without it. Once the scan is done,
  the next one, pinned for it, reads it.
- **Read whole or not at all.** A page must be a list of curations in
  increasing id order past the scan's position. A curation that cannot be
  read (its collection or curator no address, say) but whose id names an
  event disputes that event. The subgraph's text is quoted in reasons and
  logs only up to 200 characters. One whose id names
  no event makes the page unreadable: the scan keeps its position and the
  repair backs off.
- **Unique across the view.** Every page is staged first
  (`shop.curation_attestation_staged`), with no RPC and no row written. Only
  once the whole pinned view is read is an event that exactly one curation
  attests confirmed. One that more than one curation attests is a
  disagreement, counted once, whatever page each came from.
- **Confirm.** The walk's RPC must show, at the event's block and log index,
  a log from the event's collection, of its kind, decoding to the stored
  event, with the attested hash. The transaction at that log's position must
  carry that hash, and the curator it gives must be the attested one. A
  staged curation is used only for the event it matched, with the same
  block time and approval. Only then is the row written, resolved: no
  provisional row exists for another resolver to finish.
- **Negatives.** A candidate whose transaction calls no committee function
  has no `Curation`. Once the scan is done, the subgraph's own `_meta` at
  each remaining event's height (`_meta(block: { number })`) must come from
  the pinned deployment, without indexing errors, at that height, and name a
  well-formed block hash, which must be the RPC log's block hash. Otherwise
  the event stays unknown, deferred. A proven height is kept for the scan
  (`shop.curation_attestation_height`) as soon as it is read, so an attempt
  cut after it asks only the RPC again. A subgraph that refuses a query of
  several heights (GraphQL errors) proves none of them: the round is halved,
  and kept so, until a refused height is asked alone. That height's events
  then wait their own backoff, unproven, while the other heights go on; the
  repair itself does not back off for it, unless every height an attempt
  asked alone was refused and the subgraph has proven no height of the scan,
  in that attempt or an earlier one (an outage). Once it has proven one, it
  is not taken for down again during that scan: a later outage costs each
  due height one query asked alone per backoff period (30 seconds doubling,
  at most an hour), and disputes nothing. The event and its transaction are
  then confirmed as above. Only a well-formed transaction calling no committee
  function is resolved with no curator. A committee call contradicts the
  subgraph, whether the rule can read its curator or not, and a sender or
  an input that is not well-formed proves nothing (deferred).
- **Fail closed.** A disagreement or an ambiguity writes no row. It is
  recorded in `shop.curation_disagreement`, one row per event, counted, and
  logged; neither side is taken alone. Its reason gives both observations,
  or says which one is missing (`missing:`, `contradicts:`, `ambiguous:`,
  `malformed:`).
- **Missing evidence is no disagreement.** An event whose evidence a request
  did not give (it failed, answered without what the check needs, or gave no
  log at all for the block, as a lagging or pruned backend does) is
  deferred on its own backoff (`shop.curation_attestation_retry`, 30 seconds
  doubling, at most an hour). The confirmation takes the least tried events
  first, so one deferred event holds back no other, positive or negative.
  The one exception is a block the chain answers with no log at all ten
  reads in a row, about three hours of backoff: that is recorded as a
  `missing:` disagreement, so an event that is not on the chain as stored
  (or a backend that lacks the block) shows in the counts instead of being
  deferred for good. Only empty answers count, in a run kept apart from the
  deferral's attempts (`shop.curation_attestation_absent`): other missing
  evidence before them counts for nothing, and a read with any other
  outcome ends the run. The next scan reads the event again. Within a scan
  a dispute is final: an answer still in flight for a disputed event (or
  one given its row meanwhile) writes neither a run nor a deferral. In the
  counts an event with a dispute standing is disputed, not deferred, even
  while a later scan's re-read of it is deferred.
- **Fences.** A scan belongs to the walk it was pinned on: its owner
  generation and epoch are stored with the pin, and once either moves a new
  scan is pinned, in one transaction that drops the old scan's staging,
  deferrals, runs of empty log answers, proven heights, kept logs and
  coverage, clears its search mark, and counts no failure. An unfinished scan is also pinned again after three failed
  attempts in a row, since its pin may be one the subgraph no longer
  serves. Every write first locks the scan's row, then takes the walk's
  reads lock, shared (a rewind holds it exclusive), and requires the same
  scan and the same walk. A row also requires its stored event to still be
  the one confirmed, block time included. The repair's scheduling state
  (the search mark, a new pin, the backoff) is written only while the walk
  and the scan id the attempt started from both stand, so an attempt that
  another one superseded leaves its successor's state alone.
- **Bounded.** An attempt spends at most 10 seconds, its database waits
  included: the whole attempt is cut at its deadline, and each of its
  transactions sets `lock_timeout` and `statement_timeout` to the time left,
  so no statement of a cut attempt goes on waiting. A single RPC request
  goes plain, never as a batch of one, and no send carries more requests
  than the round's size, so at one each request goes alone. An endpoint
  that answers an array with none of its requests and then answers a plain
  request, in that call or a later one, gets plain requests only for the
  rest of the process, so the refusal costs one round trip; a failed array
  or plain request (down or slow, not refusing) is no refusal, and a
  refusal with no plain answer within ten minutes expires. Network calls
  stop a fifth of the budget early, so every round they complete is saved.
  Each subgraph call and each RPC request takes at most half the budget.
  The confirmation's rounds (`confirm_chunk`, 100 at most) halve after a
  round a slow endpoint cut with nothing settled, and double back after a
  whole one. A subgraph that fails or stalls backs the repair off on its own
  (`retry_after`, 30 seconds doubling, at most an hour), and the walk goes on
  publishing. So does an attempt that fails on its own first reads, without
  counting a failure, and only for the scan it began on, never a successor's
  (one on the same scan after a handover waits that backoff, 30 seconds).
- **Every completed request is kept.** A step that takes several requests
  goes on, in the next attempt, from the last one that completed:
  - the pin's search mark;
  - each page, with the scan's position;
  - each proven height;
  - each event's checked log (`shop.curation_attestation_log`: its
    transaction's hash and index, kept until the transaction is read, with
    the checked identity of the candidate it was checked against).

  So a source slow enough that one request fills an attempt still finishes
  every step. A kept log names the checked identity of the candidate it was
  checked against (a digest of its position and checked fields), and the
  transaction it gave. It is written only while the stored event is that
  candidate, and used only for the hash the candidate must carry. The
  statement that writes a row confirmed from it requires that kept row, as
  it is then, with the confirmed candidate's identity, position and
  transaction: if none matches, nothing is written, the kept log is
  dropped, and the next attempt reads the log again. A kept position that
  no longer holds its transaction is forgotten, and the log read again.
- **Re-scans.** A finished scan starts again, at a newer pin, at most once a
  day while candidates still have no row: a day after its negatives check,
  or after its end while some negative was never proven. It reads disputed
  events again: agreement writes the row and clears the dispute in one
  statement. A finished scan with its negatives checked also starts again
  as soon as the debt check finds an owed candidate it did not cover (see
  the idle check below); each such re-scan is logged at info level, since
  it reads every page again.
- **No subgraph, no repair.** Without a collections subgraph the step does
  nothing, and the native curation read answers None for collections with
  pre-upgrade curations. A node that owns the Polygon catalogue logs an
  error-level line at startup while any remain. Dropping the subgraph URLs
  (#2806 step B, with the Builder queue's move to the native curation read)
  must refuse while `RepairCounts::complete()` is false: while any candidate
  is row-less, unresolved or unchecked (`rowless`, `unresolved`, `unchecked`
  below all 0). That refusal counts live (`repair_counts`), or reads the
  status summary below only while it is fresh and counted on the current
  walk: a stale, foreign or absent summary never satisfies it.
- **Counts.** `/v1/indexes` reports `curations`, counted in one snapshot:
  - `rowless`: candidates with no row;
  - `unresolved`: candidates with a row not resolved;
  - `unchecked`: candidates resolved with a NULL curator before the strict
    rule, not checked again yet;
  - `unknownCollections`: the collections any of them leaves unknown;
  - `reasons`: the rows whose last read settled nothing, by reason
    (`undecodable`, `malformed`, `other_tx`, `no_tx`, `rpc`), 0 included;
  - `recheck`: the check's cumulative `checked`, `kept`, `flipped` and
    `unclassifiable`;
  - `disagreed`;
  - `deferred`;
  - the scan.

  A job of its own, `curation-status-summary` (fleet-wide, on a node that
  runs the Polygon mainnet collections index), counts them every thirty
  seconds into one row (`shop.curation_status`), counted and written on one
  snapshot with the walk it counted (owner generation, epoch) and when. All
  of a refresh, from the wait for a connection to the commit, runs within
  ten seconds of one deadline. The collections walk never waits for it, and
  an RPC outage that stops the walk's gate doesn't stop it: the counts are
  the database's alone. A pass that fails or panics is logged and the next
  one runs on time. The public route never reads the history:
  `/v1/indexes` reads that row and adds `computedAt`, `ageSeconds` and
  `stale`. A summary older than five minutes (compared on the timestamps;
  only `ageSeconds` is whole seconds), or counted on another walk, is
  served with every count unknown and `stale` set; the next refresh
  rewrites one counted on another walk, without waiting out the thirty
  seconds. There is no fallback to counting the history once a summary
  exists: a summary goes stale only when its refresh keeps failing, which
  means the database is failing, and a read of the history would fail the
  same way. Every answer carries `stale`,
  `computedAt` and `ageSeconds`, whichever way it was read: `stale` is true
  whenever the counts are unknown, and the time and age are null when the
  counts were read live or could not be read. The summary is for display:
  no decision reads it.

  A count that cannot be read is null, never 0; so is every count while the
  collections walk has no cursor. A `/v1/indexes` call has two seconds in
  all, on one deadline: the summary's read, then, on a node with no summary
  yet, the wait on a read of the history in flight and that read itself. A
  summary that can't be read in time, or at all, answers null counts; the
  history is read only when there is no summary. That read serves the calls
  of thirty seconds for its database (host, port, socket and name, which is
  the user's own when the connection names none), and a call waits only on
  the read in flight for its own database. One that runs out of time
  answers null counts and serves only five seconds.

  Both the refresh and the status reads set PostgreSQL's statement and lock
  timeouts to the time left before every statement, since a timeout restarts
  with each statement. A statement still running at the deadline is
  cancelled by the server, so a call that gave up leaves no connection
  waiting on a lock behind it. The refresh commits with
  `synchronous_commit = local`: no timeout ends a wait for a synchronous
  standby, and the summary is for display and counted again by the next
  refresh, so its commit waits for none.

  The Builder's queue reads per-collection readiness, not these counts.
- **Workload.** Two statements read the candidates' whole history:
  `rowless_candidates` (the owed rows) and `repair_counts` (the counts). Both
  run the shared candidates rule: every pre-start `set_approved` event, and a
  window over every `add_item` and `rescue_item` event, by item.
  - **Where they run.** `rowless_candidates` runs once per gate attempt that
    has work; the negatives check reuses its rows. `repair_counts` runs in
    the status summary's job, every thirty seconds (cut at ten), and once at
    startup on an owner without a subgraph. It runs on a
    `/v1/indexes` read only on a node with no summary yet (shared for thirty
    seconds, cut at two).
  - **The idle check.** Every gate attempt first reads the repair's row
    alone. If an attempt found nothing to do less than a minute ago
    (`debt_checked_at`), this one reads nothing else. Otherwise it checks
    the debt (`rowless_candidates`, up to the finalized height). There is
    nothing to do when:
    - nothing is owed; or
    - the scan pinned on the walk as it stands is finished, its negatives
      are checked, no staged event it still covers is waiting, and every
      owed candidate is accounted for by it: covered by it, as it is, and
      staged, disputed by it, or deferred. A residual of disputes counts.

    An owed candidate that a finished scan doesn't account for is debt that
    scan did not cover: an event stored or changed since its pin without its
    row, or one newly finalized. Its curation may be in the subgraph,
    unread or read before it was owed, so a new scan is pinned and the pages
    are read again. Any debt, whatever stored it,
    therefore shows up within a minute. The steady state costs one debt
    check a minute (100 to 160 ms), a residual of disputes included, apart
    from the daily re-scan.
  - **Measured cost.** On mainnet's volume, synthetic (about 3 million
    `issue` events, 150,000 other events, 48,000 `add_item`, 17,800
    `rescue_item` and 7,400 `set_approved`), each statement takes 100 to
    160 ms. They read about 66,000 rows through
    `collection_event_replay_idx` (`kind <> 'issue'`) and sort them for the
    window. Re-measured with the strict rule's counts, `repair_counts` takes
    90 to 101 ms. Carrying only each candidate's position and collection
    through the rule measured the same: the planner already drops the
    columns the counts don't read. So the rule keeps one shape for every
    reader.
  - **No new index.** A partial index on `(network, contract_address,
    item_id, block_number, log_index) WHERE kind IN ('add_item',
    'rescue_item')` measured no gain: 100 to 110 ms with it, because the
    window's sort dominates.
  - **Row counts.** The repair's own tables hold at most one row per
    candidate (about 25,000 on mainnet), and the staging at most one per
    curation (about 15,000). They are cleared at each new pin, which writes
    the coverage, one row per candidate, in its own transaction.
- **The fallback**, if this assumption is ever refused, is to prove each log
  against Polygon's checkpoints on Ethereum (`RootChain.headerBlocks`). That
  means a Merkle proof of the block in its checkpoint (`bor_getRootHash` over
  sub-ranges), then receipt-trie and transaction-trie proofs.

**Resolution.** The gate then reads the unresolved rows. Its work is
transactions, one read each however many events they carry: it picks up to
200 due transactions per attempt, the least tried first, then the oldest, by
their first due row. A due row another writer holds is not picked while it
is held (`SKIP LOCKED`), so it never sits at the head of the line. With each
transaction picked come its other unresolved rows in its block, due or not,
each with its version: one read of a transaction serves all its rows. An
attempt holds 400 rows at most: the rows picked come first, then their
transactions' other due rows (a row another writer holds among them), then
rows waiting their retry, so no other row pushes a picked one out, and a
transaction with more due rows than that is taken alone, up to it. Rows past the bound wait for a later attempt and are logged at info.
- A row without the transaction's index gets it from its block's
  `eth_getLogs`: the log at the event's index, from its collection, of its
  kind, and with its hash. Once found, the index is kept on the row, so a
  later attempt reads only the transaction. A kept index whose position
  then gives another transaction, or none (a `null` answer), is forgotten,
  and the next attempt finds the event in the logs again; a read that fails
  keeps it.
- The transaction is read by its position, with
  `eth_getTransactionByBlockNumberAndIndex`. An endpoint answers that from
  the block's own data; a pruned node keeps the hash lookup only for recent
  blocks and answers an old hash with `null`. The answer counts only when
  its hash is the row's own: a hash names one transaction, so its sender and
  input are the curator's evidence. Rows at one position share its read,
  each checked against its own hash.
- The save requires the row to be the version read (`xmin`) and its hash
  unchanged: a rewind or a replacement between the read and the save leaves
  the event unresolved, to be read again. There is no other write: a
  transaction's other rows resolve only through their own fenced writes.
- A save first locks its rows with `FOR UPDATE SKIP LOCKED`: a row another
  writer holds is skipped, never waited on, and read again by a later
  attempt. A row taken while its retry was ahead keeps its retry state when
  its transaction's read fails.
- Each row has its own outcome, and every write to it is fenced by its
  version and hash, deferrals included. Only a row whose own request failed,
  timed out, or was answered without it has its `attempts` raised, so the
  others go first, and its next read put off (`retry_after`: 30 seconds,
  doubling per attempt, at most 6 hours), so a row that keeps failing does
  not take the gate's time on every attempt. The gate warns at its 1st, 2nd,
  4th, 8th... attempt. A chunk whose save fails has its due rows put off.
- Transactions are read and saved 10 at a time, with all their rows. The
  resolution has what the check leaves of the 15-second budget (10 seconds
  at least). No request starts in the last tenth of that window, which is
  kept for the save, and every transaction's lock and statement waits end
  with the window. Each batch of reads is sent as one JSON-RPC batch, then,
  if the endpoint refuses or stalls on it, as plain requests one by one,
  each waiting 5 seconds at most: a stalled request fails on its own, and the
  rows read with it are saved. A row not reached before the deadline, or
  whose request the deadline cut short, is left as it was, and what was
  read before it is saved, so the walk waits no longer and every attempt
  keeps its progress.

`catalyst_chain_index::curations::curations` derives the curations at read
time, at or below the published fold, as the subgraph does, and
`latest_curations` takes each collection's newest:
- a `SetApproved` before the rescue start block (20,841,775 on Polygon,
  5,706,678 on Amoy), approved or rejected as the event sets it. The caller
  names the chain, and a chain the collections walk is not bound to on
  `matic` (its cursor's `chain_id`, read in the same statement as the
  rows), or none, is refused;
- from that block on, a `RescueItem` of an item an earlier `AddItem`
  created (a rescue alone creates none) that changes the content hash the
  item last had (from its previous `AddItem` or `RescueItem`);
- every `RescueItem` at the start block itself.

Its id is `collection-txHash-logIndex`. A collection's newest is the latest
block time, then the greatest id byte by byte, as the subgraph orders them.

The read answers each requested collection on its own, under the caller's
spelling; addresses match whatever their case. A collection is
unknown while any of its events, at or below the fold, that can be a
curation by these rules has no resolved transaction, since an unknown
curator could be the newest. A `SetApproved` past the start block, or a
`RescueItem` that changes nothing, never makes it unknown, and another
collection's unknown curation never does. The answers come from one
statement, so they see one snapshot. The cost grows with the requested
collections' item histories. On a production-shaped history (5,863
collections, about 28,000 item and approval events):
- the Builder queue's size, about 330 collections, reads in about 2 ms;
- 1,000 collections in 5 ms;
- every collection in about 90 ms.

**Factory list reads ahead of the walk.** The gate reads the lists at the
finalized block, usually past the walk's cursor, where a reorg is invisible
to the walk. Every read there names the block by hash (EIP-1898), in batches
and in the single requests they fall back to alike: what is read and the
hash it is stored with are one block's, and an endpoint that left that block
refuses the read. Only the provisional reads go to `latest`. A final row
keeps that height and hash, and until it is `verified`, before each attempt:
- a row with no hash (written by an index published before hashes were
  kept) needs no read where a walk with its full history holds its exact
  slot (below): it is proven there, with the creation's block as its height,
  so a published walk does not wait for its lists to be read again. Any
  other is undone without a read: it becomes provisional again, to be read
  again;
- at or below the cursor of a walk with its full history, the walk's own log
  decides, slot by slot, with no header asked. A factory's list grows only by
  the push after each `ProxyCreated` it emits (both factories'
  `createCollection`), so slot i is the factory's i-th walked `ProxyCreated`
  in (block, log index) order. That one naming the row's address, at or
  before that height, proves the row (`verified`; from then a rewind below it
  undoes it). Anything else is undone, and the slot is read again: with
  CREATE2 a collection keeps its address on a branch that created it in
  another order, so the address alone proves nothing;
- otherwise (ahead of the walk, or on a walk without its full history,
  whose log lacks the older collections) the endpoint's hash at that height
  is asked. Another hash undoes the row; the same one leaves it as it is. A
  header never proves a row: two replies may come from two branches.

Undoing runs under the reads lock (see Projection), exclusive, and raises
the walk's epoch, so a read in flight from the left branch is not written;
nothing is written if a rewind or a new owner moved the walk since the
check began. Headers go in batches of 100, then one request each for what a
batch did not answer whole, or for all of them on an endpoint that takes no
batches; a header the endpoint does not serve fails the attempt. One
attempt asks at most 100 heights, going on from where the last stopped
(`shop.collection_walk.checked_through`), so every height is asked within a
few attempts. They are the heights of attempts that read a list past the
walk's cursor: a handful once the walk is at the head.

So a collection replaced at a list index above a lagging cursor is read
again by the next attempt, and the window that walks it commits without a
rebuild.

**Decoding.** Every factory collection shares one ABI for these topics. A
log of a walked topic that does not decode fails its window instead of
being skipped. A `ProxyCreated` from any contract other than the two
factories fails it too. Strings are read as lossy UTF-8, with NUL removed.

**Ethereum v1.** On Ethereum mainnet the same switch walks the closed
collections-v1 catalogue (`shop::market::collections_v1`) over the
`TRADE_RPC_URLS` 1 entry (else `ETH_RPC_URL`), from block 8,828,687: no v1 collection has code
before it. Ethereum holds no collections v2. The filter is static: the 42
contracts of `content/src/validator/onchain/contracts/collections-v1.json`,
with `AddWearable`, `Issue` and `OwnershipTransferred`. There is no gate, no
factory list and no creation read. The logs go to `shop.collection_event`
under the shared kinds:
- `add_item`: the wearable id in `metadata`, the maximum issuance in
  `max_supply`, no item id;
- `issue`: the wearable id, the issued id in `amount`, the beneficiary;
- `ownership_transferred`.

A log of a walked topic from any other contract fails its window. The fold
follows the collections subgraph's v1 handlers:
- a collection has a row from its first `AddWearable`. Its name and symbol
  come from the vendored data (`collections-v1.json`,
  `collections-v1-symbols.json`). Its owner at that block (after the whole
  block, as the subgraph's `owner()` call read it) is its owner and creator.
  It is completed and approved, never editable;
- each `AddWearable` is the next item, numbered from 1, created by the owner
  at its block. Its rarity, name, description, category and body shapes
  come from the static representation of its wearable id
  (`wearables-v1.json`, from `decentraland/collections-graph`
  `src/data/wearablesV1`, the first in the subgraph's search order). It has
  no price and no beneficiary;
- an item's supply is its count of `Issue` logs, and `available` is the rest
  of its maximum issuance. `sold_at` is 0: there is no primary sale, and
  secondary sales come with the sales index;
- `created_at` is the `AddWearable`'s block time. The subgraph's
  `dcl://halloween_2019` values (1572278498) predate that contract's
  deployment block (1572280351); the fold keeps the chain's.

An `AddWearable` whose wearable id has no representation is left out of
`shop.items` and logged. The collection still counts it, and the next item
is numbered after it. `catalyst_index_collections_v1_unrepresented_items`
reports how many the committed projection leaves out. It is recounted from
the log up to the projected block after each committed publication
(`ChainIndex::published`, which `chain_walk::close` calls after the commit),
so a publication rolled back sets nothing, and a process's first
publication, an event-free one included, restores it. It is absent only
until then. It never holds the publication. On mainnet every one of the
438 items has a representation.

An Ethereum walk starts with its `rebuilt` flag false. While the flag is
false, every publishing attempt rebuilds the catalogue from the whole
log, even on an event-free pass. Only the post-commit
`ChainIndex::published` callback sets the flag. A new process or lease
starts a fresh walk instance, as does an interrupted or panicked
attempt whose state is discarded. A failed pass or mid-walk divergence
withdrawal clears the flag through `abandon()`. A rewind also invalidates
the stored projection height. A publication rebuilds when that height
is absent or an event was walked past it. Otherwise, once the flag is
set, an event-free publication leaves the rows in place.

A rebuild also publishes the v1 royalty catalogue
(`shop.v1_royalty_collection`, `shop.v1_royalty_item`) from the rows it
wrote, through `shop.publish_v1_royalty_catalogue`, as a completed
Ethereum mirror pass does. While the index owns Ethereum and its
projection stands, the sales summary uses that proof for v1 royalties.

**Projection.** A native writer projects the networks in its effective
`MARKETPLACE_COLLECTIONS_INDEX_OWNS` list, independently of
`MARKETPLACE_MIRRORS_ENABLED`. The list can include both networks, one
network, or be explicitly empty. The mainnet mirror posture supplies the
default. The projection writes the network's catalogue rows from the
log and the Polygon creation reads in the transaction that publishes
the fold (`chain_walk::mark_folded` and `ChainIndex::publish`). The
walk's owner fences the transaction. Readers see the rows, their
projection height and the publication together. A walk outside the
ownership list keeps logging events without projecting them.
`shop.collection_projection` holds one row per network:
- `owned_at` is set in the transaction of the first projection, even when
  Polygon still has unresolved collection creations and commits with
  `pending > 0`. The mirrors then skip that network and the catalogue
  gate refuses reads that need it until a publication clears the pending
  count. The NFT and sales address loads can use a standing projection
  in the meantime. The projection's address set omits new contracts
  still waiting for their creation reads. A hand-back clears ownership.
- `projected_through` is the block the rows stand at.
- `pending` counts the walked collections without a row at that block,
  waiting for their creation read. The catalogue is complete only at 0.
- `generation` grows with every projection and hand-back, so two reads under
  the same generation read the same rows.

The mirror refuses to write a network the fold owns, and its job skips that
network: no page is read. It keeps walking the others. Both take the
network's advisory lock (`pg_advisory_xact_lock(0x636f6c6c, <chain id>)`)
around the ownership check and the write: the mirror shared, for each page,
and the projection exclusive. So a page that read the network as unowned commits
before the projection that takes it, and none commits after.

A projection folds the events past `projected_through` onto the stored
rows. It folds a collection again from its creation in three cases:
- it has no row yet (created since, or waiting for its creation read);
- an event names one of its items that has no row (metadata no item type
  takes);
- the walk rewound. A rewind clears `projected_through`, and the next
  publication rebuilds every row of the network in its transaction,
  replacing the rows it does not produce, the mirror's included.

A rewind also undoes the gate's reads taken past its point, so a read of a
branch the chain left is read again on the new one:
- it deletes the creation reads taken past it;
- it makes the factory list rows read at a finalized block past it, or at an
  unrecorded block, provisional again;
- it raises the walk's epoch (`shop.collection_walk`).

It holds the reads lock (`pg_advisory_xact_lock(0x72656164, <chain id>)`)
exclusive. A write of those reads holds it shared, and checks that the walk's
owner generation and epoch did not move since its reads began. So a read
taken before a rewind is never written after it, and one written while it
runs is undone by it. An operator's rebuild runs the same rewind from the
start block, in its own transaction, so it undoes them all and raises the
epoch too.

A collection waits, with no row and without holding the publication back,
in either case:
- until its creation read exists (a proven one, see Creation state);
- while that read was taken past the block and no walked event sets the
  value it gives.

The fold from the creation reads the collection's events other than mints
through the partial index on them, a few hundred thousand rows. Mints come
in three forms:
- the mints of item minters with a finite allowance, which it replays;
- each item's highest issued id;
- the block time of the item's newest mint by the CollectionStore,
  aggregated from the store's issues.

A rebuild aggregates the whole log once. A resume reads only the events past
`projected_through`, by the primary key.

The rows follow the contract where the collections subgraph differs:
- global and item minters and managers are sets; an account is listed once,
  while its newest grant set it, in address order;
- the store sells an item while it is a global minter or holds an allowance
  for the item, and an item it can sell from its addition is listed from
  then (`first_listed_at`);
- each mint an item minter calls spends one of a finite allowance, unless it
  called while it was the creator or a global minter, as `_issueToken` does.
  `shop.items.minters` and `minter_allowances` hold the item minters with an
  allowance left, and what they hold;
- an item's supply is its highest issued id.

Item metadata follows the subgraph's format: `w`, `sw` and `e` items,
wearables with a known category, emotes with an unknown category as `dance`,
and an emote's social outcome as `simple_outcome`, `multiple_outcome` or
`random_outcome`. Search text folds ASCII letters alone, as the subgraph's
helper does. `sold_at` is the newest primary sale only; secondary sales come
with the sales index.

`shop.items.content_hash` is the subgraph's `contentHash`: the hash the
item's newest `AddItem` or `RescueItem` logged, empty when the item carries
none. The fold writes it from the log, so a rebuild keeps it. The items
mirror copies it from the subgraph for a network the fold doesn't own.

**Reading the catalogue.** These readers of `shop.collections` and
`shop.items` open one `REPEATABLE READ` transaction first
(`market::catalogue::begin`):
- descriptive: `/v1/collections`, the `/v1/contracts` collection list,
  `/lambdas/collections`, the lambdas wearables and emotes catalogue, the
  creator search, and the campaign collection tags;
- priced: `/v1/catalog` (v1 and v2), `/v1/items`, `/v3/catalog/items`,
  `/v1/trendings`, the item leg of `/v1/prices`, every `/v3/catalog` shop feed,
  the search suggest, credits pricing, and the coupon favourites job;
- authorizing: the import check.

In that transaction the reader reads, in one statement per request, per
network: the ownership marker, the `collections` cursor, the projection's
row, the mirrors' passes, whether the catalogue holds rows of the network,
and whether a collections event was walked past the publication. It decides
readiness by the source that owns each network, then reads its rows in the
same snapshot, so a rewind, a republication or a hand-back that commits
meanwhile never splits an answer. A reader that joins the open trades
(credits pricing included) reads their pass and verdicts in the same
snapshot, at the read's instant. That instant also decides the rows' open
trades, trade floor and coupon window, on every page of the read.

The shared catalogue admission statement is uncached and probes:
`collection_projection (network)`, `chain_cursor (indexer, network)`,
`mirror_state (mirror, network)`, the first row of `collections` and of
`items` by their `(network, …)` keys, and the first `collection_event` past
the publication by `(network, block_number, log_index)`.

Catalog v1 and v2 read resale listings from the legacy order book on the
catalogue snapshot. The book must stand at the published NFT fold and have
no queued refold or unacknowledged writes to orders or ownership. The request
clock decides which orders have expired. Open orders must still belong to
the seller. The item is the NFT's folded item ID on Polygon and the
collection URN plus the Issue's wearable ID on Ethereum v1. The item and
collection must belong to the served chain. The route admits the collection
publication on each network used by the legacy leg, including its mirror
pass when that network is mirrored.

Listing filters, price bounds and explicit listing-dependent sorts need a published
local book and return the required source's 503 while it is unavailable.
Exact item and contract filters scope which networks the book must cover.
An ordinary page can still use the admitted item catalogue when the book
is unavailable. It leaves out the legacy listing contributions until that
book can answer. When a sort does not depend on listings, the read selects
the page and its count first and aggregates legacy listings for those items.
The default cheapest sort orders candidates by the same price the page
displays. For two-network v1 pages and requests scoped to Polygon within
the first 1,000 results, the reader can use a prefix of 2,049 live orders from
`legacy_order_open_price_idx` when membership does not depend on listings
and the request has no explicit contract or item filter. Polygon requests
limit the prefix to Polygon orders before taking the cheapest rows. The reader
ranks those orders after the usual ownership proof, together with the mint prices.
A full prefix proves the page only when every selected price is strictly
below the highest raw prefix price. The exact total comes from the
eligible items. The reader then loads all listing details for the selected
item keys on the same snapshot. If the prefix cannot prove the page,
the reader uses the full query. The `catalog price prefix evaluated`
debug event records whether the proof covered the page on a cache miss.

For the v1 `recently_listed` sort and the on-sale `cheapest` and
`recently_sold` sorts, eligible shallow pages that include Polygon
select the filtered catalogue keys first. The reader groups live Polygon
orders by contract and the item ID encoded in the folded NFT token ID.
For each item it checks orders in rank order until one passes the same
ownership and published-fold predicates as the full book. That order
establishes the newest listing, cheapest listing or resale existence,
respectively. The item rank and count use that evidence with the existing
mint rules. Ethereum uses its full legacy order leg. The selected page
gets complete listing fields in the same snapshot.

V2 combines the legacy counts and prices with backed v3 resales. A v3
resale needs published NFT ownership even when the legacy book is withheld.
Polygon mainnet uses the folded item ID without the collection publication.
Ethereum v1 and testnet attribution also use the served collection copy.
V3 mint offers need a collection publication for the minter permission.
Explicit mint-only V2 reads require this proof. Ordinary pages omit an
unavailable contribution and keep the item page.

V1 shares a short memo under `MARKETPLACE_CATALOG_CACHE_TTL_SECS`. Before
using it the route admits the book on its read snapshot and keys the result
by the catalogue copies, each NFT publication and the next legacy order
expiry on its network. A withdrawal, republication or crossing an expiry
changes the key before reading prices. Open orders outside the page can
shorten the interval and trigger a fresh read. The partial
`legacy_order_open_expiry_idx (network, expires_at)` supplies the first
future expiry per network. A request waiting for a fetch of the same key
releases its database connection.

The transaction holds a pooled connection, so a reader never waits on
anything else while it holds it:
- pool work that reads no catalogue row runs before the transaction opens or
  after it is released; what does read the catalogue reuses the transaction;
- a route with an external call (the EIP-1654 signer check, or, without the
  mainnet sales index, the trending readers' subgraph query) first opens a
  short read for the gate, so a refusal answers at once. It then releases
  the read for the call, opens it again, checking readiness again, and reads
  the whole page on that read. The answer's `as_of` comes only from the read
  that supplied its rows;
- with the mainnet sales index, the trending readers read their sales signal
  on the catalogue read itself (see "The trending signal"). The creators ranking checks its gate, the
  sales publications and its memo on one read, and ranks on that read on a
  miss, or on every request when the read takes a network from the mirrors;
- a request never waits on another's memo fetch while it holds the
  connection.

A read that writes (the campaign tags) runs `SERIALIZABLE`: two replacements
of one tag's set cannot both commit, even when the tag was empty, and the one
that fails starts again on a new snapshot.

These readers decide a permission, a price or a wait from the catalogue
without the gate's transaction. On a network the index owns, each reads the
index's verdict (the gate's state columns,
`catalyst_chain_index::catalogue::STATE_COLUMNS`) in the
statement or snapshot that reads its rows. On any other network each keeps
its current check (a mirror pass, or none):
- authorizing: the credits guards' contract role and item record
  (`policy_entry::item_facts`), the relay contract allowlist and
  `/v1/contracts/{address}`, a public item order's creator
  (`POST /v1/trades`), and a coupon's collection creators
  (`POST /v1/coupons`: a coupon prices its collections on every page that
  shows them);
- priced: the MANA resolver's contract role, item record and CollectionStore
  price, in one statement (the guards and the resolver share it, so they
  never judge one item on different facts);
- descriptive: the inventories' and NFT pages' item check
  (`owned_items::check`, in the read's snapshot). An inventory memo (an
  owner's copies, the by-owner answer, the backpack) and the nft leg of
  `/v1/prices` are keyed by the catalogue copy their snapshot read
  (`catalogue::CatalogueCopies`: the index's projection generation, or the
  mirrors' passes) beside the nft index's publications, so a republication
  of the catalogue alone misses them;
- Social's badge processor (see "Badge processor"): its recounts read the
  descriptive verdict, and its sales job waits by the notices' rule;
- the sale, bid and royalty notices' wait (`ItemWait::decide` in
  `catalyst_chain_index::catalogue`), which Social's badge processor shares.
  - On an owned network, every sale of a token the catalogue describes waits
    until the index's publication covers its block, and so does a bid on a
    contract the catalogue does not list yet. Every collection and item
    added by then is in the catalogue, so a missing one never comes; a row
    read before then may be a rewound branch's, so it never picks a
    recipient. A LAND, estate or NAME token, which other sources describe,
    never waits for it.
  - Under the mirrors, only a sale whose item has no row waits, until a
    complete items pass an hour after the sale; a bid on an unlisted
    contract never waits.
  - Under the mirrors nothing waits past a day: the sale is then described
    from whatever rows there are, so a stalled mirror never freezes a
    cursor. On an owned network there is no such bound: a sale waits for the
    publication over its block however long the index refuses, so an
    unverified row never picks a recipient and no sale is given up because
    its producer fell behind. An index that refuses for good freezes these
    producers until it is fixed or the network is handed back through
    `MARKETPLACE_COLLECTIONS_INDEX_OWNS`; they then drain under whichever
    rule applies. A frozen producer shows as a growing lag:
    `shop_notification_cursor_lag{producer}` for the sale, bid and royalty
    notices (set after each page: 0 once a page reads everything up to the
    published block, for bids the lower of the sales and nft indexes',
    otherwise the blocks still ahead of the cursor; a pass whose index is
    not published leaves it as it was) and
    `badges_processor_cursor_lag{source}` for the badge sales logs.
  - A sale's description, its collection membership and its wait come from
    one snapshot (the royalty notices' from the statement that joins the
    items).

While the index refuses:
- the relay, the item order and the coupon answer 503 with the index's
  reason, and `/v1/contracts/{address}` answers the unavailable envelope
  naming `collections-index`;
- the credits rule refuses the line as `Incomplete`, and the MANA resolver's
  line names `collections-index`;
- the item check refuses as the gate does;
- a notice holds its cursor.

These readers of the same tables read whichever source wrote the rows and
decide nothing from them:
- display joins: the bids, lists, listings and users pages, neighbours, the
  stores page, subscription delivery, the activity's NFT transfers and
  cancelled trades, the trade-events walk's item metadata, the explorer
  lambdas (`lambdas_explorer.rs`), explore's OpenSea metadata
  (`explore/src/opensea.rs`), and the sales index's reads that join the
  catalogue (public sales, item rankings, collection counts, seller
  evidence, wallet assets and the creator sales scope). On an owned network
  such a page may show a name, image or rarity from a projection a rewind
  has not replaced yet. Between a hand-back and the mirror's next pass it
  may miss the network's items;
- the walks' address sets: the NFT walk's and the sales index walk's
  contract sets, and the sales index's coverage checks (`sale_fold`,
  `sale_history`), take the catalogue as it stands;
- Social's deployments job reads a wearable's rarity from `shop.items` when
  its entity lacks one (an item's rarity never changes).

The storage collector names `shop.items.image` among the columns that hold
no blob reference, and reads no catalogue row.

A network the index owns follows the publish marker. A pass walks before it
folds and publishes, so `folded_block = last_block` would refuse every read
while one runs; the marker does not. Every purpose needs:
- the cursor bound to the chain this node serves for that network (a
  testnet node reads none from a mainnet walk), out of quarantine, not
  diverged;
- its whole history walked, and a fold published;
- the projection standing at that fold (`projected_through = folded_block`);
- no collection waiting for its creation read (`pending = 0`).

On top of that:
- a priced read (a minter price, `available`, a credit price) needs the
  publication within 30 minutes;
- an authorizing read (the import check) needs that too, and no collections
  event walked past the publication;
- a descriptive read serves the last publication however old.

The mirrors' rule covers every network the index does not own that a read
may return rows of. Every stored pass there must be bound to the chain this
node serves, a network with no subgraph configured included, since its rows
are read too. Each network the read may return rows of (the catalogue holds
rows of it), configured or not, needs a complete pass of each mirror the
route reads; so does each configured network the index does not own. A
priced read needs the items pass within its money budget. A descriptive or
authorizing read (the import check) takes any complete pass. A network
holding rows with no pass and no subgraph configured names its subgraph,
since no pass can come.

With no subgraph configured, a network an index owns answers. An unscoped
priced read names the subgraph of the network without a source; a
descriptive or authorizing read serves the passes the tables record. The
lambdas catalogue falls back to asking the subgraphs only when the mirrors
refused and no network is owned by the index or awaiting configured native
ownership.

A memo over catalogue rows is filed under what its read saw: each mirror's
pass on each network it may take rows from, configured or not (the oldest
alone would not move when a newer network's pass does), and each owned
network's publication and projection generation. The creator directory is a
display aggregate that keeps its stated staleness (15 minutes, kept up to an hour), so it is filed
under which source serves each network: an ownership change files it anew.

The NFT and Polygon sales walks take their collection addresses from the
chain-bound rows in `shop.collections`. On a network the index owns, the
walks require an existing projection height, a cursor bound to the expected
chain with full history and no quarantine or branch recovery. The projection
can stand at any age and through catch-up closes that clear the fold marker.
A rewind invalidates the projection. On other networks the walks wait for
the collections mirror's first complete pass, with testnet verification.
Each load checks the gate on the snapshot that supplies its addresses, so
a hand-back between the job gate and that load waits for the mirror. The
NFT walk keeps contracts recorded in `shop.nft_contract` if a replacement
catalogue omits them. Historical source comparisons also include a
registered address when the requested window overlaps its recorded backfill.
Newly discovered contracts enter through the existing backfill lane when
they predate the live window.

### Mainnet catalogue cutover

The mainnet mirror posture defaults to `matic,ethereum` with the
collections index enabled for the mainnet chain pair. A start or stop
block override in the environment excludes its network from the default
list. Sepolia and Amoy keep both mirrors and their subgraphs. Island and
journey leave ownership empty and their mirrors off.

On mainnet the posture derives the rest from the effective ownership list:
- `MARKETPLACE_MIRRORS_ENABLED` is off while the index owns both networks,
  and on when a network is left to the mirror. A network with a replay start
  or stop block counts as left to the mirror, even when listed explicitly.
- Both collections subgraph URLs stay set on every mainnet mirror node: for
  the mirror of a network left to it, and for the Builder's on-chain routes
  (`builder/src/onchain.rs`), which Builder and the web Shop's Sell page read,
  until those routes read the collections index (#2806). The catalogue,
  trending, owners, NAMEs and first-wear notifications don't read them.
- The Builder routes merge both networks, so a node without both URLs (an
  operator blanked one) answers 503 "marketplace data unavailable" on
  `/v1/{address}/collections` and `/v1/{address}/items`. The curation route
  still answers its committee there, which Sites reads for the Creator Hub
  curator seat, with `collections: null` instead of the queue, as it does
  when the queue read fails. It never answers partial or empty data.
- `MARKETPLACE_SUBGRAPH_URL` is set off mainnet only: a mainnet node reads
  LAND and DCL NAMEs from its own indexes.

These are defaults. An explicit value in the environment wins, including an
inherited `MARKETPLACE_MIRRORS_ENABLED=false` or a blank URL. At startup a
mainnet `serve` logs one line naming each subgraph fallback still on and why
("mainnet subgraph fallbacks"). The posture expands from the environment
before the arguments are parsed, so set ownership in the environment. A
command-line `MARKETPLACE_COLLECTIONS_INDEX_OWNS` or
`MARKETPLACE_COLLECTIONS_INDEX_ENABLED` that hands a network back is refused
at startup unless the effective settings give that network a mirror:
`MARKETPLACE_MIRRORS_ENABLED=true`, passed with it since the posture left the
mirrors off, and a set collections subgraph URL. The posture already sets
the URL on mainnet, so pass one only if the effective URL is blank.

Once `shop.collection_projection.owned_at` is set, bounding or disabling
the walk or removing the network from `MARKETPLACE_COLLECTIONS_INDEX_OWNS`
leaves database ownership in place. Until hand-back, keep the network
in every running writer's ownership list or stop its collections walk
on every writer. A walk that keeps publishing outside the ownership
list advances `folded_block` while `projected_through` stays behind.
The mismatch makes the catalogue gate refuse the network for every
purpose, including descriptive reads. The mirrors continue to skip
the network while ownership stands.

When the walk is stopped, descriptive reads can serve a standing fold
at any age. Priced and authorizing reads require freshness, and a
rewind can withdraw readiness for every purpose.

A separate API reader uses the committed database ownership of each
network. While a network is unowned, the reader uses its own effective
collections settings to decide whether that network is awaiting takeover.
A reader that still expects native ownership can refuse a request with
`503 collections-index` for a missing takeover proof even while the
writer is warming with an empty ownership list, or after hand-back.
A configured native network can use an existing complete mirror pass
bound to the served chain before its first projection. Each requested
mirror needs that proof, including an empty copy. Priced reads also
need a fresh items pass. Once ownership commits, catalogue reads that
need that network follow the native publication. A brand-new mainnet
database with the default settings has no mirror copy, so it serves the
catalogue only after the collections index's first publication. An existing
database upgraded to the default settings before its index publishes stops
its mirrors and serves their last complete passes until then: descriptive
reads at any age, priced reads only while the items pass is fresh. Warm the
index first, as the runbook below describes.

The lambdas catalogue can read a configured collections subgraph when
the local mirror gate refuses and the snapshot has no owned networks
and the reader expects no native takeover in the request's scope. A
reader whose ownership settings differ from the writer's can therefore
lose this fallback before takeover or after hand-back. A failed database
snapshot also prevents fallback.

The native Shop readers on a mainnet mirror-posture node need neither
collections subgraph URL; the Builder address reads, which Builder and the
web Shop's Sell page use, need both (above). The trending readers (`/v1/trendings`, `/v3/catalog/trending`,
`/v3/catalog/creators`, the suggested floor and the suggest tiebreak) read
the mainnet sales index, and `/v1/owners` reads the NFT index; that posture
walks both. A node with `MARKETPLACE_SALES_INDEX_ENABLED` or
`MARKETPLACE_NFT_INDEX_ENABLED` explicitly off still reads the trending
signal or `/v1/owners` from both URLs. A missing one returns a named 503 at
request time (the suggest only drops its tiebreak) while local catalogue
reads keep working. The mirror posture validates each network separately.
Subject to its bounded replay check, it allows a blank collections URL for a
network configured to project natively or when mirror jobs are disabled. A
direct read without its source therefore never stops startup: its route
answers a named 503 and the startup line names the URLs still set. Startup
refusal is reserved for invalid writer posture, such as a required mirror
with no URL.

**Before switching an existing database**

1. Run the owner-aware NFT and sales walkers on the database before handing
   over the catalogue. To warm the collections walks with the mirror still
   serving, explicitly set `MARKETPLACE_COLLECTIONS_INDEX_OWNS=` on
   every writer, including standby writers, and enable
   `MARKETPLACE_MIRRORS_ENABLED=true` on the mirror workers. Keep the
   subgraph URLs that supply those mirrors. Align the API readers'
   effective ownership lists with the warming settings. Under the mirror
   posture the empty list alone turns the mirrors on (both URLs are set
   already), but an inherited `MARKETPLACE_MIRRORS_ENABLED=false` or blank
   URL overrides that default: remove it on the mirror workers.
2. Verify `shop.chain_cursor` rows for `indexer='collections'` and the
   networks being handed over. Polygon is chain 137 from block 15,202,000.
   Ethereum is chain 1 from block 8,828,687. Each cursor needs full history,
   a published `folded_block` and `folded_at`, and no quarantine or detected
   divergence. Check that each required `shop.mirror_state` pass on the
   warmed catalogue has a non-null `last_complete_pass_at` and the right
   `chain_id`. A legacy pass with a null chain ID needs a new complete
   pass before it can serve during takeover. If the mirrors stop
   refreshing during the switch, a stored items pass can age out for
   priced reads before the first publication. Ethereum's first walk
   takes about 37 minutes of back-to-back passes.
   See [the measured replay](METRICS.md#ethereum-collections-v1-first-walk).
3. Pause automatic releases of the catalogue writers for the cutover
   window. Stop the catalogue writers sharing the database. Set the same
   explicit `MARKETPLACE_COLLECTIONS_INDEX_OWNS` list on every writer
   and standby that could publish, including processes with mirrors
   disabled. For a two-network takeover, set it to `matic,ethereum`.
   Align readers that expect native ownership before resuming traffic
   through them. Remove the warming phase's explicit
   `MARKETPLACE_MIRRORS_ENABLED=true` unless a process still needs it: with
   both networks owned, the mainnet posture leaves the mirrors off (it keeps
   the collections subgraph URLs for the Builder routes), and the startup
   line names anything still on. Keep the replacement writers running
   through the first publication on every network being handed over.
4. Check ownership and publication for every network being handed over.
   Edit the `VALUES` list to match the cutover scope. A network still
   appears if its cursor or projection row is missing.

   ```sql
   SELECT selected.network, selected.expected_chain_id, c.chain_id,
          p.owned_at, p.projected_through, c.folded_block,
          c.folded_at AS folded_at_utc,
          now() - (c.folded_at AT TIME ZONE 'UTC') AS publication_age,
          c.full_history, c.quarantined_at, c.diverged_at, p.pending, p.generation,
          c.last_block,
          CASE WHEN c.folded_block IS NOT NULL THEN EXISTS (
              SELECT FROM shop.collection_event e
              WHERE e.network = selected.network
                AND e.block_number > c.folded_block AND e.block_number <= c.last_block
          ) END AS walked_past
   FROM (VALUES ('ethereum', 1), ('matic', 137)) AS selected(network, expected_chain_id)
   LEFT JOIN shop.collection_projection p ON p.network = selected.network
   LEFT JOIN shop.chain_cursor c ON c.network = selected.network AND c.indexer = 'collections'
   ORDER BY selected.network;
   ```

   Before resuming automatic releases, check that each handed-over
   network has `owned_at` set, the expected chain ID, full history, and
   no quarantine or divergence. Require `projected_through = folded_block`
   and `pending = 0`. PostgreSQL stores `folded_at` as a timestamp without
   time zone in UTC. Priced and authorizing reads allow a publication
   age up to 30 minutes and up to 10 minutes of clock skew ahead.

   Exercise a valid signed check on `POST /shop-api/v1/import-checks`.
   While `walked_past` is true, expect a catalogue readiness refusal.
   Retry once the outstanding events publish. A higher `last_block`
   on its own is fine when there are no intervening catalogue events.

   In one `REPEATABLE READ, READ ONLY` transaction, record the projection
   height and count rows in `shop.collections` and `shop.items` for its
   `network` and `chain_id`. Compare the counts with the warmed
   catalogue at the same chain and block. Use a warmed mirror capture
   pinned at that height or obtain a fixed-block capture of its upstream
   for the recorded height. A mirror pass's wall-clock time gives no
   common height for a count comparison. Check catalogue and royalty
   reads, confirm the NFT and Polygon sales cursors advance, and check
   that badge sales runs and the mirrors skip the owned networks. Resume
   automatic releases after those checks pass.

**While the first projection runs**

The publishing transaction locks the collections cursor row and takes
the network's exclusive catalogue advisory lock. On Ethereum, a
publishing attempt with `rebuilt` false locks any existing projection
row to invalidate it before taking the advisory lock. The replacement
rows, ownership and publication commit together with Ethereum's v1
royalty catalogue.
A mirror-sized fixture took 1.270–1.314 s on Polygon (6,196 collections
and 11,986 items) and 22–25 ms on Ethereum (42 collections and 438 items).
Both probes waited about 1.27–1.31 s on Polygon and 18–21 ms on
Ethereum. A heavier Polygon history took 2.180–3.261 s, with waits of
2.175–3.257 s.
[Mainnet projection benchmark and lock measurements](METRICS.md#mainnet-first-catalogue-projection)

Before commit, readers still see the previous committed ownership and
rows. Catalogue reads can serve the proven mirror copy while mirror
writes to that network wait for the lock. Without the mirror proof the
catalogue answers `503 collections-index`. The NFT and Polygon sales
walkers still use the collections mirror gate while ownership is unset.
They wait when it cannot admit their address read, then use the standing
projection once ownership commits. Catalogue readiness also checks the
published fold and unresolved collections.

An interruption before commit rolls back the entire projection, including
ownership and the cursor publication. The committed event log and
`fold_through` stay. On the next publishable pass the new owner starts
the projection again from that log. The heavier Polygon retry took
2.167 s.

If publication is still running after two minutes, leave automatic releases
paused. From a database session with access to the writers' activity,
look for the publishing backend. This query shows transactions using the
catalogue lock, including waiters, and transactions whose current or last
statement touches the cursor or projection. Edit the chain IDs to
match the cutover. Use the writer's application name or logs to confirm
which candidate is publishing.

```sql
SELECT a.pid, a.application_name, a.xact_start, a.state,
       a.wait_event_type, a.wait_event, l.objid AS chain_id,
       l.mode, l.granted, pg_blocking_pids(a.pid) AS blockers, a.query
FROM pg_stat_activity a
LEFT JOIN pg_locks l ON l.pid = a.pid AND l.locktype = 'advisory'
    AND l.classid = 1668246636 AND l.objid IN (1, 137) AND l.objsubid = 2
WHERE a.datname = current_database() AND a.pid <> pg_backend_pid()
  AND a.xact_start IS NOT NULL
  AND (l.pid IS NOT NULL OR a.query ILIKE '%UPDATE shop.chain_cursor%'
                         OR a.query ILIKE '%shop.collection_projection%')
ORDER BY a.xact_start, a.pid;
```

Use the publisher's `blockers` array to find the sessions delaying it.
A mirror page with an ungranted `ShareLock` on the same catalogue key
and the publisher in its own `blockers` array is queued behind the
publication. A mirror page holding a granted share lock and listed in
the publisher's array can delay the publisher.

If aborting the switch, stop all catalogue writers sharing the database
and confirm their transactions have ended before running the query in
step 4. Use the committed `owned_at` value separately for each selected
network.

- If `owned_at` is null, leave that network out of the explicit
  `MARKETPLACE_COLLECTIONS_INDEX_OWNS` list on every writer and standby, and
  restore its pre-cutover mirror settings on the mirror workers:
  `MARKETPLACE_MIRRORS_ENABLED=true` and the network's
  `*_COLLECTIONS_SUBGRAPH_URL`. The mirror posture derives the switch from
  the list and keeps the URL set, but an inherited
  `MARKETPLACE_MIRRORS_ENABLED=false` or blank URL overrides them. Keep the existing catalogue rows and mirror passes.
- If `owned_at` is set and the network is returning to the mirror, follow
  the hand-back below. Keep any network staying native in the ownership
  list on every writer.

Restart the writers after settling the settings and completing any required
hand-back for each network.

**Handing a network back to the mirror**

Hand-back takes the advisory lock before touching the projection row.
It can deadlock with Ethereum publication, which takes those locks in
the opposite order when invalidating the row. Run hand-back only after
ownership has committed and all catalogue writers have stopped and their
transactions have ended.

1. Stop every catalogue writer, including standby writers that could
   acquire a lease, and wait for their transactions to end. On each
   writer set the same explicit `MARKETPLACE_COLLECTIONS_INDEX_OWNS`
   list of networks that stay owned, or an empty value if neither
   stays owned, in the environment rather than on the command line. A
   writer left on the mainnet posture default can reclaim a handed-back
   network on its next publication, even with mirrors disabled. On the
   mirror workers, enable `MARKETPLACE_MIRRORS_ENABLED=true` and set the
   handed-back network's collections subgraph URL explicitly. The posture
   derives the switch from the list and keeps the URL set, but an inherited
   `MARKETPLACE_MIRRORS_ENABLED=false` or blank URL overrides them; with the
   mirrors on, a blank URL is refused at startup. Align the readers'
   effective ownership lists too, so they apply the mirror rule after
   hand-back. Keep the URLs required by direct subgraph reads on those
   readers.
2. Before restarting, run this transaction. It takes the exclusive
   catalogue lock and removes the network's rows, pass markers and ownership
   together. For Ethereum, replace `'matic'` with `'ethereum'` and use `1`
   as the advisory lock's chain ID.

   ```sql
   BEGIN;
   SELECT pg_advisory_xact_lock(1668246636, 137);
   DELETE FROM shop.items WHERE network = 'matic' AND EXISTS (SELECT 1 FROM shop.collection_projection
          WHERE network = 'matic' AND owned_at IS NOT NULL);
   DELETE FROM shop.collections WHERE network = 'matic' AND EXISTS (SELECT 1 FROM shop.collection_projection
          WHERE network = 'matic' AND owned_at IS NOT NULL);
   DELETE FROM shop.mirror_state WHERE network = 'matic' AND mirror IN ('collections', 'items')
      AND EXISTS (SELECT 1 FROM shop.collection_projection WHERE network = 'matic' AND owned_at IS NOT NULL);
   UPDATE shop.collection_projection SET owned_at = NULL, projected_through = NULL, pending = 0,
          generation = generation + 1, updated_at = timezone('UTC', now())
    WHERE network = 'matic' AND owned_at IS NOT NULL;
   COMMIT;
   ```

   For Ethereum, add the two deletes below inside the same transaction,
   before the ownership update.

   ```sql
   DELETE FROM shop.v1_royalty_item
    WHERE EXISTS (SELECT 1 FROM shop.collection_projection
                  WHERE network = 'ethereum' AND owned_at IS NOT NULL);
   DELETE FROM shop.v1_royalty_collection
    WHERE EXISTS (SELECT 1 FROM shop.collection_projection
                  WHERE network = 'ethereum' AND owned_at IS NOT NULL);
   ```

   The ownership guard makes a retry safe after the mirror recovers.

3. Restart the writers with the updated settings. The mirror's first
   complete collections pass admits the NFT and sales address loads again.
   Catalogue reads wait for their required collections and items passes.
   On Ethereum, the same transaction deletes `shop.v1_royalty_collection`
   and `shop.v1_royalty_item`, removing the completed catalogue proof
   used for Ethereum v1 royalty attribution in sales summaries. The
   mirror passes publish that proof again.

## Auth API relay state workload

`/auth-api` (`services/catalyst/explore/src/api/auth_api/`) is the sign-in
relay: a client posts a signing request, a wallet page recovers it by id and
posts the outcome, and the client polls for it; a signed identity is parked
for one pickup by a device. The gateway spreads `/auth-api` across the API
replicas round-robin without affinity, so the state lives in three
`explore_api` tables (`schemas/11_explore_api.sql`) every replica reads and
writes through the explore pool, as the upstream auth server keeps it in Redis.

Socket.IO sessions hold the requests they create on the replica that owns
the connection. The gateway consistently routes Engine.IO polling and
upgrades by client address. While the replica has bound requests, it checks
their live validation and outcome state through one primary-key batch query
per 500 ms pass. The socket and HTTP poll share a row-locked outcome claim.
If the socket cannot queue the event, the claim rolls back for HTTP pickup.

Workload: a sign-in is one create, one or two recover reads, a validation mark
at most, one outcome and a poll about once a second until the outcome lands;
an identity is one create and one pickup. Rows are small (a challenge of a
few hundred bytes; an outcome or identity of 1-2 KB with its auth chain) and
short-lived. The caps bound the live set: at most 10,000 undelivered
unexpired requests (100 per creating network) and 10,000 unexpired
identities (100 per network). No production rate is measured.

- `auth_requests`: one row per request, keyed by its UUID. `status` moves
  only forward, `pending` -> `signed` -> `fulfilled`; `outcome` is set exactly
  while it is `signed` (a `CHECK`). The outcome is stored by
  `UPDATE ... WHERE status = 'pending'`, so of two answers the second finds it
  signed (400). It is delivered once: the poll's `UPDATE ... FROM (SELECT ...
  WHERE status = 'signed' FOR UPDATE) RETURNING` moves it to `fulfilled` and
  clears `outcome`, `params` and `challenge`, so a concurrent poller on any
  replica waits on the row, finds it fulfilled and answers 410. A request
  expires 5 minutes after its creation. Reads answer 404 after expiry, and
  the periodic sweep deletes expired rows.
- `auth_identities`: one row per parked identity, keyed by its UUID, holding
  the identity document with its ephemeral private key for at most an hour.
  The key is stored in clear, as the upstream auth server keeps it in Redis:
  it is never logged, but the row reaches the WAL, the streaming replicas and
  the backups, which keep it after the row is deleted for as long as they
  are retained. A copy of the key signs for the identity's account until the
  expiration in its auth chain.
  A deep-link create for a client that holds a verifier (Creator Hub) binds
  it to the client's `authRequestId` (`auth_request_id`, lowercase), which
  the client derives from the verifier it presents on pickup
  (`x-identity-verifier`); other identities stay unbound and keep the IP
  check. The pickup locks the row (`SELECT ... FOR UPDATE`), decides, and
  deletes it in the transaction that writes its tombstone when it is served,
  expired or refused for its IP, so exactly one pickup gets it; a concurrent
  one waits on the row, finds it gone and reads the tombstone. A bound
  identity is served only to its verifier, from any network; a pickup with a
  wrong or missing one (401) leaves the row parked.
- `auth_identity_tombstones`: why an identity is gone (`consumed`, `expired`,
  `ip_mismatch`, or NULL while parked and once evicted by the sweep or an
  operator's revoke), for the 404 bodies, kept 14 days and at most 50,000
  rows: a create past that stores none, and a pickup sets the reason of the
  row its create stored or, when there is none, inserts one only under the
  same cap. Pickups take no lock, so concurrent ones can pass the count
  together; the overshoot is at most the pickups in flight.

Caps: once its chain passes the checks that need no RPC, a request create
counts its network's live rows without any lock and refuses one over the
per-network cap (429) there; an identity post does the same only when a
validator is configured and its chains need a contract-wallet call. When a
contract-wallet call is coming, the network's and the replica's contract-wallet
budgets are checked first, so a request with none left gets its 429 without the
count. A flood from one network thus neither reaches the contract-wallet RPC
nor queues on the lock. Then a create takes `pg_advisory_xact_lock` on one key
per table (`hashtextextended('explore_api.auth_requests:admission', 0)` and the
identities' twin), counts the live rows and those of its network in one pass
and inserts in the same transaction, so concurrent creates on every replica
admit one at a time and never overshoot. A full request table first drops
expired requests, then the oldest delivered ones, just enough to admit
one more. The count scans the table, bounded by the caps to about 10,000 rows;
sign-in creates are rare enough that serializing them on the lock costs nothing
measurable.

Magic account deletion inserts one short-lived row per verified request into
`explore_api.magic_deletion_attempts`. A digest of the wallet address and Magic
token ID is the unique key. An advisory transaction lock serializes the
one-use claim across replicas. The default hourly caps allow 3 attempts per
wallet, 20 per network and 120 globally. A network is one IPv4 address or an
IPv6 /48. Requests with no trusted source share a network bucket. A refused
request writes nothing and counts in
`explore_magic_deletion_rate_limited_total` by the cap it hit. Admission counts the preceding hour
through the requested-at index, which also serves the one-day expiry sweep.
The row stores the wallet and source digests and the outcome category. A row
still marked requested can represent an interrupted operation. The table
holds neither DID tokens nor Magic response payloads. The relay sweeper
also prunes these rows when Magic deletion is configured.

Contract-wallet budget: contract-wallet calls (`isValidSignature`, including
those of the signed-fetch chain on `POST /identities`) are budgeted in process
memory (no table), since a forged chain stores no row for the caps to count: 20
calls per network per minute, 200 shared by requests with no network, 200
shared by networks past 4,096 tracked ones, and 1,000 per replica. The calls
behind a request, outcome or identity that is stored are given back; failed
calls are not. A network past its budget gets a 429 before the RPC. The budget
keys an IPv6 caller by its /48 (the pending-request cap keeps its /64), so a
whole /48 shares one 20-call budget: on a shared carrier or hosting range one
sender can spend it and bring everyone in that range a 429. About 50 networks
of forged calls together can spend the replica's 1,000 in a window: every
contract-wallet sign-in on that replica then gets a 429 ("on this node") until
the window ends, while EOA chains are unaffected; the replica logs a warning
once per window when that happens. During an RPC outage, after 20 failed calls
(about 10 sign-ins) a network sees that 429 instead of the 503 for up to a
minute. Below this budget, the node's shared validator applies its own to every
contract-wallet check that reaches the RPC on any route
(`shared::eip1654_budget`, also in memory): 120 RPC calls per client source a
minute (an IPv6 caller by its /64) and 480 per IPv6 /48, each admitted before it
is sent, with a 429 past it; a cached acceptance spends nothing. An
`isValidSignature` check is one call; a verification-block lookup spends one
per call it makes.

Expiry compares the stored instant with the handling replica's clock, so
replicas need synchronized clocks (NTP). The periodic
`auth-api-identity-sweep` job runs on every replica every 30 seconds. It
deletes expired requests, expired identities, tombstones older than 14
days and, when Magic deletion is configured, Magic deletion attempts older
than a day. Each row is deleted once across replicas. The expiry indexes
(`auth_requests_expiration_idx`, `auth_identities_expiration_idx`,
`auth_identity_tombstones_created_idx`,
`magic_deletion_attempts_requested_idx`) serve those deletes. The Magic
admission's hourly count reads that last index too. Every other read and
write is by primary key. Nothing references these rows and they
reference nothing: no FK. The bootstrap defines the tables; an existing
database gains them from the object pass, so no step exists. A restart of
every replica keeps the relay's state.

## Estate data documents workload

`land_authz.estate_data_event` (`schemas/33_land_authz.sql`) holds the
Estate registry's data documents, so the map metadata of a dissolved estate
(a minted Estate token holding no LAND) carries the name and description
the atlas reads from the marketplace subgraph.

- **Input:** the Estate registry's `CreateEstate` and `Update` logs, fetched
  by the land-authz pass in the same `eth_getLogs` as the rights topics.
  One log per estate mint and per metadata edit. The LAND registry emits
  `Update` under the same topic for parcel data; those logs are fetched and
  dropped before timestamp hydration. Neither volume is measured; the
  extra LAND logs count toward the endpoints' per-response log cap and may
  narrow the ranges a pass reads.
- **Row:** one per log whose document parses as version 0, with the
  subgraph's `buildData` over graph-ts `parseCSV`
  (`land-authz/src/events.rs`). `name` and `description` are NULL when the
  document omits them. A document that does not parse writes no row, as
  the subgraph keeps no data for it. Key `(block_number, log_index)`, the
  log's own position, as `authz_event`.
- **Write:** appended in the transaction that writes the range's
  `authz_event` rows and advances the cursor, with `ON CONFLICT DO
  NOTHING`. A decode failure never fails the pass: the row is skipped.
- **Read:** `LandAuthzState::dissolved_estate`, on the published snapshot
  (`ready_snapshot`): one `token_right` primary-key probe, one
  `estate_land_estate_idx` probe and the latest row by
  `estate_data_event_estate_idx`. It runs only for an estate the tile grid
  does not hold (`/v2/estates/{id}`, `/v2/contracts/{estate}/tokens/{id}`).
- **Invariants:** an estate's latest row names it. A later document that
  omits a field leaves that field empty; the subgraph's merge may keep the
  earlier value there instead (unverified). A reorg rewind deletes the rows
  past its block in the transaction that deletes the log's. A registry
  switch keeps the rows of the old registry, which reads never match
  (`token_address`). No FK: rows reference no table and nothing references
  them.

The table and its index are new objects: the object pass creates them on a
stamped database, so no step exists. On a node whose index already passed
the Estate registry's history, the table holds only the documents indexed
after the upgrade, and a dissolved estate's name and description read empty
until the operator sets `LAND_AUTHZ_REPLAY_FROM_BLOCK` to the Estate
registry's deployment block (mainnet 6,236,547, the marketplace squid's
`EstateProxy` start block) and unsets it once the index publishes again.
That replay re-reads both registries from there; until it publishes,
readers use the subgraph fallbacks and Genesis collaborator grants fail
closed. Its duration is not measured. Completeness check: `SELECT
min(block_number) FROM land_authz.estate_data_event` is at or below the
first `CreateEstate` block.

## Map grid build workload

`explore_api.map_grid` (`schemas/11_explore_api.sql`) holds the tile grid
behind the explorer map routes (`/api/v{1,2}/tiles`, `/api/v2/tiles/info`,
`map.png`, the minimaps and the parcel and estate metadata). The node
builds it from its own indexes.

- **Open trades:** the build reads them through `unified_trades`, which,
  with the listing legs on, also reads `shop.trade_listing_legs`,
  `shop.trade_listing_dirty` and `shop.trade_listing_state` ("Shop open-trade
  listing legs").
- **Job:** `explorer-map-grid` (`explore/src/api/map/mod.rs`, `watch`),
  leased, started once the land-authz index and Shop's reader are attached,
  whatever `EXPLORER_MIRRORS_ENABLED` says. It builds when its inputs
  change, not on a timer: every 5 s it reads their marks (`Watcher`), with
  the land-authz readiness and the clock, in one REPEATABLE READ, READ ONLY
  transaction, so an observation that found the index published never
  carries a clock from after it stopped being. A pass (`run_pass`) runs
  when they moved since the ones the last pass read in its own snapshot,
  at its clock, when a change held back by the publication floor may
  publish, when a failed pass's retry is due (1 minute, doubling to 5), when another
  publisher stored a revision during the last pass, or after 10 minutes
  without one (a safety net). Moved marks wait while not every source is
  ready (a pass could not build; the marks move again once they are, and
  the safety pass still runs and records what it waits for), while a change
  is held back (the pass at the floor's end reads every input) and while a
  failed pass waits for its retry, unless every source turned ready
  meanwhile; marks that cannot be read move nothing. So a failing read or
  pass backs off instead of building every 5 s, and a source briefly
  unready (a LAND walk between its commit and its fold) fails no pass. Because later marks are compared with the
  pass's own, a change that lands after its snapshot moves them even when
  a later change reverts it (a rental listed, then closed). A pass that
  could not read its marks vouches for nothing: the next readable marks
  run a pass before any check, and a second such pass in a row backs off
  as a failed one does, as does a pass that finds its body current but
  cannot record the check. Only marks equal to the pass's record its
  revision checked again.
  Each mark is a durable counter raised in the transaction that rewrites
  rows in place, a position in an append-only log, or a digest of the very
  rows the build reads, so equal marks mean equal inputs:
  - The land-authz marks (`LAND_MARKS_SQL`): the cursor's readiness, its
    `rewrites` count and the newest folded LAND/Estate rights event and
    estate data document, each a backward scan of its primary key from the
    published block. `land_authz.index_cursor.rewrites` is raised in the
    statement of a reorg rewind, a replay rewind and the legacy block-time
    repair (which can run while the index is published); between two
    raises both logs only grow past the published block and the rights are
    their fold, so a rewind that refolds to the same positions with other
    facts still moves the marks. An event past the published block leaves these rights marks unchanged.
  - Shop's marks (`land_map::land_market_marks`, one statement on the
    same connection and database clock): the nft, trade-events and trades
    readiness; the Ethereum nft cursor's `reorg_rewinds` and `rebuilds`
    (`shop.chain_cursor`, raised in the transaction of a rewind, of the
    rebuild that clears the projection and of the estate repair's refold);
    the two registries' live orders at that clock (expiry compared in
    seconds rounded half up, as the build compares it) and their newest order
    event; their names' count and newest document; and the SHA-256 of the
    open MANA trades and of the open rental listings exactly as the build
    reads them at the clock. The trade digest uses the published open
    verdicts and the signer's published LAND/Estate ownership. It drops
    trades with same-token transfers past that publication.
    The counts and digests are taken at the clock, so an expiry moves them
    too. Digesting every order and name instead would cost about 170 ms a
    read on the synthetic database below.
  - With nothing moving and every source ready, the job records the
    revision the last pass left current checked again: an `UPDATE` of
    `explore_api.map_grid.checked_at` guarded on that revision's stamp and
    `etag`, on the lease's session, at most once a minute. A check that
    finds another revision stored records nothing and runs a pass at once.
    A pass that stores a grid or finds its body equal to the stored one
    sets `checked_at` too. `checked_at` is `/v2/tiles/info`'s `checkedAt`,
    the time the map's age label reads (beside `serverNow`, the process's
    clock when it answers, which the label measures it against: a
    cross-origin client may not read the `Date` header), and stops moving while a source is
    down or the build is not running. The same body carries `landVersion`
    and `overlayVersion` (`tiles::land_version`, `tiles::overlay_version`):
    short SHA-1 hashes of the tiles' type, joins and estate, and of that
    plus their prices, order expiries and rental expirations. Each process
    computes them from the tiles once when it builds or loads a revision;
    the row does not store them. The pass marker, `map-grid` in
    `explore_api.mirror_passes` (`GET /mirrors`), records build passes
    only; a check is not one.
  Every process also runs `explorer-map-grid-reload` every 10 s (`follow`):
  one primary-key read of the row's stamp and `checked_at`, a reload only
  when another process stored a newer grid, `checkedAt` only for the
  revision it serves, and one read of the pass marker for what the build
  waits for.
- **One snapshot:** every read below runs in one REPEATABLE READ, READ ONLY
  transaction, the one the land-authz index opens once it finds itself
  published for the configured registries
  (`indexer::ready_snapshot`; a database error fails the pass as itself,
  not as an unpublished index). The build's clock is that snapshot's
  `now()`: every comparison the build makes (the readiness windows, expiry,
  the stamp, the publication floor) uses that one PostgreSQL transaction
  clock. Shop's readiness checks and rows run
  on the same connection, which `serve` hands to Shop through
  `src/serve_adapters.rs` (Shop sits above Explore). The LAND facts, the
  index cursors and Shop's rows are therefore one state of the database: a
  rewind committed during the build, a withdrawn publication or deleted
  rows, is invisible to it, and the next pass sees it whole.
- **LAND reads** (`explore/src/api/map/build.rs`): every LAND `token_right`
  row with coordinates, its `estate_land` row and the `authz_event` row its
  `(updated_block, updated_log)` names, by primary key, for the time of its
  last rights event. Every Estate `token_right` row that holds LAND, with
  the same event join and the name of its latest `estate_data_event` at or
  before the snapshot cursor's `folded_block` (`estate_data_event_estate_idx`,
  one probe per estate), the bound the marks read it with: a document the
  walk committed past the fold shows once it is folded.
- **Shop reads** (`shop/src/market/land_map.rs`): the Ethereum
  `shop.nft_order` rows of the LAND and Estate registries, whatever their
  status (primary-key range). The `shop.land_data` rows of both registries,
  with the `shop.nft_event` row their `(updated_block, updated_log)` names,
  by primary key. The open `public_nft_order` trades that sell a token of
  either registry (`catalog::unified_trades_cte_of` scoped to the two
  contracts, `idx_trade_assets_sent_contract`), priced in MANA: received
  as an ERC-20 (asset type 1) whose token is the chain's MANA
  (`listings::mana_token`); another token or a USD-pegged price is not a
  MANA amount. The open, unexpired
  `signatures.rentals` rows of both registries signed for the grid's chain
  and its Rentals contract, with their periods.
- **Readiness:** the land-authz index published for the configured
  registries; the grid's chain being Ethereum mainnet, the chain this grid reader covers; the nft index published on Ethereum and bound to chain 1
  (`shop.chain_cursor`, `chain_walk::ready_sql`); and `shop.trades`
  readable (a recent complete trades-mirror pass read in the snapshot, or
  local authority); and the trade-events index current on Ethereum, whose
  verdicts (`shop.trade_chain_state`) close a sold or cancelled trade, as in
  the Shop's own listings, which fail closed the same way. A source that is not ready fails
  the pass, naming it in the marker's `last_error`, and nothing is built.
  The held grid keeps serving. Until a grid exists, every map route answers
  the unavailable envelope (503, `Retry-After: 60`, `no-store`, no
  validators, even to a conditional request), naming the source the build
  recorded, or the grid itself (`map-grid`, no `configure`) before any
  build has.
- **Parcel metadata reads** (`land_map::parcel_data`, through
  `ShopLandMarket::parcel_data`): each parcel document request
  (`/v2/parcels/{x}/{y}`, the LAND registry's
  `/v2/contracts/{address}/tokens/{id}`, the OpenSea resolver's LAND leg)
  that the HTTP caches do not answer needs the LAND's data document. It is
  read on one pooled connection and in one statement: the nft index's
  publication on Ethereum and the LAND's `shop.land_data` row by primary
  key. The trades sources do not gate it. Each process reuses an answer for
  60 s (8,192 tokens at most), runs at most 4 reads at once (a request waits
  2 s for a slot), and after a refused or failed read makes none for 5 s,
  so a burst of uncached requests, or one during an outage, costs the
  shared pool little. The parcel takes that row's name (`Parcel x,y` when
  empty or absent) and description (`""`). The document is read apart from
  the grid, so the grid stamp never validates it: a parcel document carries
  its cache policy without `Last-Modified` and is never 304. Without an
  answer (no reader, the index not published, a database error, no slot)
  it takes the tile's name and an empty description with `no-store`. The
  OpenSea resolver serves that answer without storing it, and prefers a
  stored answer, even a stale one.
- **Write:** the stored row is the grid's revision. `etag` holds the hex
  SHA-256 of the body a build stored (the canonical JSON, tiles in key
  order), and `last_updated_at` its stamp, which only grows. A pass reads
  the row (or its absence) in its input snapshot, as the revision its
  inputs follow, and compares its body with that revision, not with what
  its process holds. An equal body writes nothing, and a process holding an
  older grid reloads the row. A different body waits until that revision
  was built 1 minute earlier (`fetched_at`, `MIN_PUBLISH_INTERVAL`), so a
  token relisted many times a minute writes at most one 4.4 MB row, and
  causes one reload in every process, a minute; the job runs the pass that
  publishes it when the minute is up. Then it is gzipped and written with an `UPDATE` guarded on that
  revision's stamp and `etag` (an `INSERT ...
  ON CONFLICT DO NOTHING` when it saw none), stamped with the current time
  in milliseconds and at least one second past it. A leased build runs that
  write on its lease's own session (`LeaseControl::with_connection`): it
  commits while the process holds the lease or not at all, and a lease lost
  while the statement waits takes the statement with it. If another publisher
  stored a revision after the snapshot began, the write stores nothing and
  the build is discarded: a pass never overwrites a revision published
  since its snapshot. A process serves a grid only if its stamp
  is newer than the one it holds, decided under its grid lock, so a slow
  reload never brings back an older revision. An order or rental that
  expires moves the marks at its expiry; the pass then publishes the change
  under the same floor. A PNG answer takes one grid
  for its validators, cache key and body, and for an estate's
  dissolved-estate redirect.
- **Rules:** atlas-server's `buildTile`, `addSpecialTiles`,
  `getEstateFlags` and `applyTrades`, with its roads and plazas vendored
  (`special_tiles.json`). The rules and the known differences are in the
  `build.rs` module docs. An order whose seller no longer owns the token
  shows no price, while the atlas still prices it until it expires: 19 of
  the 412 tiles the atlas priced by a legacy order on 2026-11-24. Bids do
  not move `updatedAt`. Rental listings are this node's own, and a listing
  is not checked against the token's current owner: the
  `rental-listing-status` job cancels one whose asset left its lessor.
  While a source is not ready, the held grid keeps its prices and listings,
  including ones that expire meanwhile, until a pass builds again.
- **Volume and cost:** mainnet holds 92,598 LAND, 65,086 of them in about
  2,700 estates. On a synthetic database of that size (1.02M rights
  events, 30,866 orders, 69,448 names among 1.07M `nft_event` rows, 52,000
  trades), measured on a laptop with Postgres 17 and a release build: the
  LAND snapshot read takes 0.47 s, the estates 16 ms, the orders 10 ms, the
  names 34 ms and the trades 16 ms. Composing the grid takes 0.14 s,
  serializing it 0.19 s (a 36.5 MB body) and gzip 0.04 s (4.4 MB stored).
  A published revision then costs the guarded write (60 to 85 ms, 4.7 to
  4.8 MB of WAL), a reload in every process (70 to 93 ms to fetch, inflate
  and parse, 50 to 130 MB of transient memory) and, for every map client
  that fetches `/v2/tiles` again, 36.5 MB (the node does not compress it).
  The 1-minute floor allows at most 60 revisions an hour (about 290 MB of
  WAL and 60 reloads per process). The live atlas published no revision in 80 minutes on
  2026-11-24 (its `landVersion` and `overlayVersion` held), so the floor
  bounds bursts, not the usual rate. Watching costs the marks every 5 s
  (under 25 s of database
  time an hour) and at most 60 single-row `checked_at` updates an hour,
  which leave the stored body untouched.
- **Deploy:** one additive step, `0066_map_grid_change_marks` (the
  `rewrites`, `rebuilds` and `checked_at` columns). Stop every process of a binary that runs
  the `explorer-map-mirror` job before this one's first build: that job
  rewrites the row's stamp without a guard. An environment that still sets
  `EXPLORER_MAP_SOURCE_URL` or `EXPLORER_MAP_MIN_REFRESH_SECS` starts, as
  the binary and the posture checks read neither. A node without the
  land-authz index, the nft index (`MARKETPLACE_NFT_INDEX_ENABLED`, mainnet
  only) or a trades source never builds a grid, and its map routes answer
  the envelope.

## Place curation overlays

Operators' place and world decisions are a few writes a day; the places mirror and the derive pass rewrite every catalogue row's `raw` on each pass. `explore.place_moderation` holds the column decisions (disabled, highlighted, content rating), and `explore.place_ranking.overlay` holds the decided `raw` keys: `ranking`, `exclude_from_ranking` and `highlighted_image`. The `place_ranking_known_keys` check admits only those keys. Each write merges its keys into the overlay and into `raw` of both catalogue legs in one transaction. Each pass reads both tables by primary key and applies `raw || overlay`, so no pass undoes a decision. A `highlighted_image` of JSON `null` is a decided clear: it also hides the image upstream still lists. The highlight image is written with the highlight decision in the same transaction (`places::moderation`). A world-scene place reads its own overlay and, for `highlighted_image` only, its world's overlay (keyed by the world name) when its own has no such key. The image shares the row's single `set_by` with the ranking keys, so a later ranking write replaces the image's `set_by` and an image write makes the row an operator decision that the places import no longer refreshes (`tooling/migration/sources/places/MAPPING.md`). Step `0106_explore_place_ranking_highlighted_image` widens the check on existing databases.

## Place removal feed

`explore.place_removal_pending` (`schemas/10_explore.sql`) is a sparse outbox
of catalogue removals. Explore's trigger on `explore.place` and
`explore.place_world_local` inserts one row per transition to removed (opt-out
is not a removal), snapshotting the place context, and keeps one lifecycle
bit per place in `explore.place_removal_state`; it is the only writer of new
rows. The comms gatekeeper (`services/catalyst/comms/src/gatekeeper/removed_places.rs`)
consumes it by shared SQL: at most 100 due rows a pass on
`place_removal_due_idx`, `owner_address` filled once when it was empty,
`cleaned_at` set in the same transaction as its destructive cleanup so a retry
cannot replay it, `attempts` and `retry_at` advanced with capped backoff, and
a cleaned row deleted, and the place's `place_removal_state` row with it once
neither catalogue holds the place and no pending row for it remains. Its context lookups read
`explore.place_indexed`, joined to `content.active_pointers` and
`content.deployments` for shared-scene rooms, by primary key or world name.
Its cleanup ends the stream keys of the removed place ("Scene stream keys").
Neither table has an FK: queue rows outlive catalogue deletion.

Workload and invariants for removal notices: one immutable recipient set per
live removal, with a durable `recipient_cursor` advanced after each Social
acceptance. In the catalogue removal transaction Explore freezes, for a Genesis
place, the valid active admin wallets of its base parcel into `recipients`. For a
World it freezes the exact scene place keys into `admin_keys` and each active admin
there with its original granter into `admin_grants` (a JSON array of
`[admin, granter]` pairs); World admins are not saved as recipients because
maintenance must first check that the granter still holds the world-wide
authority. Its plain MVCC read of `social.scene_admins` (`place_id`,
`admin_address`, `added_by`, `active`) takes no Social row locks and performs no
Social writes. A re-grant before the first maintenance pass overwrites
`added_by`, `added_at` and `removed_at` on the row; the frozen wallets and pairs
keep the evidence. Safety cleanup also adds the pairs of the World grants it ends
to `admin_grants`, in its own transaction, before notification enrichment runs.
Enrichment then reads the owner, the permission surfaces and the grants (live,
ended by this removal, and frozen), and saves the complete set in one write.
Missing external authority leaves `recipients_resolved=false` with the frozen
evidence unchanged; a saved owner alone is never a complete set.
Retries reuse the complete set and original event time. Initial historical
feed seeding sets `notify=false`, retaining cleanup without sending old notices.

The catalogue legs keep `removal_admin_keys` as exact local evidence. Before
final scene retirement, Explore snapshots currently active identity keys when
no backing `worlds.world_scenes` remain. Removed identities from older
lifetimes are excluded. The removal trigger freezes their union with current
active keys into `place_removal_pending.admin_keys`. An actual scene insert
clears only catalogue evidence, with ordered active-identity locks before
catalogue writes; importing an identity alone cannot clear it. Queue rows
survive re-adds. The existing world-row lock serializes publication; imports
lock affected worlds and identities in order and retire only saved bindings
whose backing scenes are gone. No grant history is inferred from parcel overlap.

## Scene admin grants

`social.scene_admins` (`schemas/40_social.sql`) holds the explicit admins of a
scene, one row for each `(place_id, admin_address)`. `place_id` is the place of
the scene, read from the active deployment by the room resolver
(`ActiveDeployment::place_key`): the `explore.world_scene_place` identity of a
world scene, the canonical base parcel of a Genesis scene (its declared base,
read at `entity_metadata -> 'v'`, when the scene holds that parcel; otherwise
its first parcel). These are the keys that scene storage uses.

Workload: one primary-key read for each scene-signed gatekeeper request of a
wallet that is not the owner (`Policy::is_admin`: `/scene-admin`, `/scene-bans`,
`/scene-stream-access`, `/cast/*`, the stream key recheck), and one read of a
place's rows (tens at most) for `GET /scene-admin`, for a room metadata
refresh and for each streaming notice (a Genesis place's base parcel, the
place of a world key's scene or, for a world removal, of each active scene,
with the grants a place removal ended at its `removed_at` on any scene of
the world). Writes are rare:
one row for `POST` or `DELETE /scene-admin`, and the place removal cleanup.

Invariants:

- A redeploy writes no row. A redeploy of the same place (a world scene whose
  footprint overlaps exactly one scene of its world, a Genesis scene on the
  same base parcel) keeps every grant. A different place has none.
- An owner change writes no row. Ownership is read when a request arrives.
- The cleanup of a removed place (above) revokes the grants made before the
  removal (`added_at`; a cleanup that runs late keeps the later ones): those
  on the places of the active scenes of a world and its queued exact retired
  keys (`explore.world_scene_place`
  by `world_name` on `world_scene_place_deployment_idx`; the id of a world
  place is the world name or an imported id, never the key of a grant), or
  those on the base parcel of a Genesis place when no enabled `explore.place`
  row (`world`, `disabled`, `base_position`) has that base. A retired
  world-scene identity is not bound to a deployment again, so no request
  reads its grants.
- The release script `schemas/releases/scene-admin-place-keys.sql` moves the
  grants of active deployments (a world scene's active identity, a Genesis
  deployment that is not deleted) from the entity id to the place. Stop all old
  API replicas before `catalyst schema migrate`, apply the script with the
  administrative database role, then start the updated binaries: an old
  binary reads and writes grants by entity id. `catalyst serve` refuses
  startup while a grant of an active deployment has the entity key
  (`ensure_scene_admin_place_release`). A binary-only rollback is not
  supported after the move; restore the matching backup. An entity that is
  active in several places (two worlds, a world and Genesis) gives each place
  the grant. For one place and wallet the script keeps an active grant before
  a revoked one, then the row with the newest change
  (`COALESCE(removed_at, added_at)`), also against a row the place already
  has. It removes each entity row that it moved. It can run again: it moves
  only rows that have an entity key, and never changes the key of a row that
  is on a parcel or a world-scene identity.
- A Genesis grant on its scene's least parcel, while the scene's place is
  another declared base, is read by no request of that scene, and no script
  moves it: the same row can be a grant made for an earlier scene whose base
  was that parcel and that the place removal cleanup has not revoked, which
  this scene does not inherit. A database that holds
  Genesis grants on parcel keys when it takes the release can hold such
  rows. The operator lists them with the check in
  `infra/containers/README.md` "Scene admin upgrade" (active Genesis
  deployments whose `social.scene_base_parcel` over `{v,scene,base}` differs
  from the one over no declared base, joined to the active grants on the
  latter) and sets `place_id` to the place on each row made for the listed
  scene.
- A row keeps the entity key when its entity is not deployed, or has no
  parcel that parses. A world scene with no active identity reads its grants
  by entity id, so a retired world scene still reads such a row inside its
  eviction window (`SCENE_EVICTION_TTL_MS`). No job deletes these rows: after
  that window no request reads them and they stay (tens of rows at most).
- `social.scene_base_parcel(parcels, declared_base)` is the one SQL copy of
  the effective base parcel that the room resolver computes
  (`ParcelSet::effective_base`). The release script and the import loads of
  scene admins and scene bans call it; `the_sql_base_parcel_is_the_resolvers`
  compares the two. Its callers pass the declared base from where it is
  stored: `entity_metadata #>> '{v,scene,base}'` for a Genesis scene,
  `entity #>> '{metadata,scene,base}'` for a world scene.

## Scene bans

`social.scene_bans` (`schemas/40_social.sql`) holds the bans of a scene, one
row for each `(place_id, banned_address)`, under a key stable across redeploys
(`ResolvedRoom::ban_key`): `<world>:<base parcel>` for a world scene (above),
the place of a Genesis scene, the canonical base parcel its admins use. A
Genesis room name carries no deployment; `ResolvedRoom::resolve_ban_key` reads
it for the relay and Cast checks, and refuses a room no deployment stands
behind (an overwritten scene) instead of reading its entity id. The scene-state
socket and its sweep read the key from the deployment they host.

Workload: one primary-key read for each scene join (`/get-scene-adapter`, a
relay admission, a Cast watcher, a scene-state socket and its sweep) and
moderation request; each Genesis relay admission and Cast watcher check adds
one resolver lookup of the deployment (`content.deployments` by entity id);
one read of a
place's rows for a room metadata refresh and a ban listing
(`scene_bans_place_time_idx`). Writes are rare: `POST` or `DELETE
/scene-bans`, and the place removal cleanup.

Invariants:

- A redeploy writes no row. A Genesis redeploy on the same base parcel keeps
  every ban; a scene on another base parcel has none.
- The cleanup of a removed place deletes the bans made before the removal
  (`banned_at`), in the transaction that revokes its admin grants: the rows on
  the place id, the `<world>:<base>` rows of the world (any base, so replaced
  scenes too), or the rows on the base parcel of a Genesis place when no
  enabled `explore.place` row has that base.
- The release script `schemas/releases/genesis-scene-ban-keys.sql` moves the
  bans of Genesis deployments that are not deleted (`deleter_deployment IS
  NULL`, as the resolver reads them, unpublished ones too) from the entity id
  to the base parcel (`social.scene_base_parcel`), keeping the newest ban of a
  wallet when two entities name one place, also against a row the place has.
  The cutover import keeps the newest ban of aliases too. Stop all old
  API replicas before `catalyst schema migrate`, then, with the
  administrative database role, re-run
  `schemas/releases/scene-admin-place-keys.sql` (idempotent: it moves only
  the entity rows left and keeps the newest change of a wallet) and apply
  `genesis-scene-ban-keys.sql`, then start the updated binaries. The re-run
  is needed on a database that ran the admin release before it counted
  unpublished deployments: `ensure_scene_admin_place_release` now refuses
  their entity-keyed grants. `catalyst serve` refuses startup while a ban of
  an active Genesis deployment has the entity key
  (`ensure_genesis_scene_ban_release`). An unpublished deployment's grants
  and bans move to its base parcel, so they apply to whichever scene later
  stands on that parcel. A binary-only rollback is
  not supported after the move; restore the matching backup. A row of an
  entity that is not deployed, or has no parcel that parses, keeps its key,
  and no request reads it. A local preview scene, which has no deployment,
  keeps its entity id. A ban on a scene's least parcel while the scene's
  place is another declared base stays where it is, as an admin grant does
  ("Scene admin grants"), and no longer refuses its wallet; the same operator
  check lists it, and the upgrade re-keys it before players are admitted
  (`infra/containers/README.md`, "Scene admin upgrade").
- A kick intent queued before the release names the entity id; the removal
  job reads its ban again on the scene's place (`legacy_ban_key`).

## Scene stream keys

`social.scene_stream_access` (`schemas/40_social.sql`) holds at most one active
stream key for each `place_id` (`scene_stream_access_active_place_key`). The
place of a Genesis scene's key is the catalogue place based on its base parcel;
the place of a world scene's key is the scene's place
(`ActiveDeployment::place_key`, its `explore.world_scene_place` identity), so
each scene of a world has its own key, streaming into its own room
([ADR](docs/adr/2026-11-21-world-stream-keys-per-scene.md)).

Workload: each scene-signed stream verb and stream link first rechecks the
keys of its place and, for a world scene, of its room (one read each and one
authority decision per key found, usually one or none), then reads the active
key it acts on; a watcher token reads that key alone. Hundreds a day: a
Genesis key by place (the partial unique index), a world scene's key by room
(`scene_stream_access_active_room_idx`), over hundreds of active rows. A
watcher of a world without a parcel, and a stream link of a world scene, count
the world's `worlds.world_scenes` rows up to two; a watcher of a multi-scene
world without a parcel reads the world's active scene-room keys up to two.
A world scene's mint, reset and presenter routes read whether its world has a
listed catalogue place (`explore.place`, `explore.place_world_local`, by
`world_name`, not disabled other than by an opt-out, the reason read from
`explore.place_moderation` by primary key); a revocation whose recheck ended a replaced key reads that
key's room binding (`explore.world_scene_place`, `explore.world_scene_binding`,
by primary key). A held row that cannot move is revoked after one LiveKit
`ListIngress`.

Invariants:

- A world scene's key is the active key streaming into its room. A row under
  the scene's place that streams into another room is not this scene's: an
  imported world-scene identity is a place UUID and can equal the catalogue id
  a world's single key was stored under, so the room, not the place, decides.
  Before a world scene stores a key under its place, such a row moves to the
  place of the scene of its room, which keeps its stream; when it cannot (its
  room has no scene, or that scene has a key of its own) it is revoked while
  idle and still under that place, before any ingress is minted; a live one
  answers 409. The move bumps the row's `streaming_state_version`, so a
  revocation read before a concurrent move is not stored.
- A key minted under the world's catalogue place before keys were per scene
  stays the key of the scene whose room it streams into: that scene reads,
  resets and revokes it, and its replacement is stored under the scene's place.
  It ends at its first replacement, a revocation or its expiry: four days, or
  later while a broadcast that was live at the deadline goes on (at most the
  four-hour streaming cap). Publisher identities keep the place they were
  minted under; a revocation evicts by room and credential, whatever the place.
- A removed world ends every active key whose room is one of its scene rooms
  (`starts_with(room_id, <world room prefix>)`), the catalogue place's
  included. Any removal event of a world place does, also one for a single
  scene's Places row, as the grant cleanup revokes the grants of every scene
  of the world. A removed Genesis place ends its own key and no key streaming
  into a world scene room.
- The notice of a world scene key's cleanup names the world (its catalogue
  place, else the world alone) with the footprint of the scene of the key's
  room, so the holders of its parcels are told; its owner is the world's.
- Of several active keys streaming into one room, every reader by room
  takes the one under its own scene's place (`place_id = admin_place_key`),
  then the newest (`streaming::ROOM_KEY_ORDER`): the verbs and the presenter
  routes act on the same key.
- A held row is moved only to a current scene (one with an identity), and
  revoked only while LiveKit reports its ingress idle.
- Rollout: stop the old API replicas before the new binaries serve. An old
  replica stores a world key under the world's catalogue place, with its
  scene in `admin_place_key`; the `BEFORE INSERT` trigger
  `scene_stream_access_scene_place` refuses a `w1:` room row whose
  `admin_place_key` is set and differs from `place_id`, so its mint fails
  instead of adding a second key to the room. Imported rows (`admin_place_key`
  NULL), updates and stored rows are untouched. Drop the trigger before
  rolling back to an older binary.

## Stream key notifications

A Cast stream key (`social.scene_stream_access`) is stale when the scene of its
room was deployed again or removed, or when its minter lost the place. The
gatekeeper checks a key on each use and in its key job
(`comms-streaming-key-recheck`: 20 keys each 600 s in place order, so every
key in `ceil(keys / 20) * 10` minutes; its cursor moves with each key and
lives in the process, and the expiry of keys is a job of its own). Its listener
(`gatekeeper::streaming::cast::listen`, the leased job
`comms-streaming-key-listener`, so one `serve` process) runs that check at once
for the place a write names, on two channels:

- `new_deployment`, payload `<entity type>:<entity id>`: each
  `content.deployments` insert and `content.unpublish_scene_*`. The listener
  keeps the scenes and checks the key of the Genesis scene that the entity is
  or replaced (`content.deployments` by `entity_id` and `deleter_deployment`).
- `world_authority`, payload `world:<name>`: `worlds.notify_world_authority`
  on a local scene inserted in or deleted from `worlds.world_scenes`, an owner
  change in `worlds.worlds`, a `worlds.world_permissions` delete and a
  `worlds.world_permission_parcels` insert (a grant narrowed to parcels no
  longer holds the world's key). The listener checks the keys of the world's
  scene rooms.

Workload: a synced node sends hundreds to a few thousand scene messages a day,
thousands in a burst during a first sync; world writes are tens a day and the
world mirror sends none. One message is one read of the active keys of its
place (`split_part(room_id, ':', 3)` or `starts_with(room_id, ...)` over the
active rows, hundreds at most) and one authority decision for each key found,
usually none. The check of every key at a subscription is one authority
decision for each active key: a LAND or NAME read, or a world permission
read, each bounded by its own timeout.

Invariants:

- `LISTEN` belongs to a session: the listener holds one connection of the
  serve pool.
- A payload names a public place: no address, no secret. Every role may
  `LISTEN` and `NOTIFY`; a payload only selects keys for the check, which reads
  the authority again. The world payload is cut at 1000 characters, so
  `pg_notify` (8000 bytes) never fails the write.
- PostgreSQL keeps no message for a session that is away: each subscription
  starts with a check of every active key, and the key job stays.
- The payloads that wait are a set: the messages for one place that arrive
  during a check are one more check, not one for each message.
- Two listeners during a lease change are safe: a revocation is one
  conditional update of the key row.
- An existing database gains the function and its triggers from the object
  pass of `catalyst schema migrate`; no step exists.

Not announced: a LAND owner or operator change, a NAME transfer until the
owner reconcile writes `worlds.worlds.owner`, a ban. The key job and the check
on each use cover them. A scene admin removal checks the key in its own
request.

Streaming notification fanout uses the same owner and permission authorities
as access decisions: LAND owner/operator/update operator/update managers and
approved-for-all wallets, or World owner and footprint-scoped grantees, plus
scene admins. Wallets are normalized and deduplicated. Invalid historical
admin strings are excluded from delivery without preventing safety cleanup.
Each credential stores its bound `admin_place_key` at issuance/reset/Cast;
the cleanup context preserves it for later resolution. Notification preparation
is bounded to five seconds, retains partial evidence on failure and never takes
publication row locks. Original place context is captured before binding recovery
and checkpointed before further fallible deferred lookups; saved snapshots
survive catalogue deletion and are never refreshed from a replacement lifetime.
Binding SQL errors and timeouts leave recipient resolution pending, including
retries after credential deactivation.

Explore owns `world_scene_binding`: one recovery fact for each distinct
`(world_name, entity_id, identity)` displaced by identity replacement,
retirement or deletion. Its row trigger inserts the old exact binding in the
identity transaction, with no Social writes or row locks. A rollback retains
neither transition nor evidence. The primary key in that order supports the
exact world/entity probe and makes replay idempotent. There is no FK because
these facts survive deletion of the source identity. There is no expiry while
legacy credentials or pending notices may need them; storage grows with
distinct displaced bindings. Comms reads these columns together with the
current binding, considering at most two historical identities and the one
active identity. A saved credential/context key takes precedence. Without one,
a successful lookup returning zero or multiple candidates records
`admin_binding_pending=false, admin_binding_unresolvable=true` in
`source_context`. Such canonical World notices complete for independently
established owner and permission holders plus preserved recipients, skipping
local-admin enrichment so parcel overlap cannot select another incarnation.
SQL errors and timeouts remain retryable instead. Before the place-context
or binding lookup, preparation freezes the `social.scene_admins` [admin,
granter] pairs of each candidate key (the saved key, or else those same
historical and active identities) in `source_context.admin_grant_candidates`;
the retry keeps the pairs of the key it settles on, so a re-grant in between
cannot replace the original granter. The
schema object pass installs this new table, function and trigger; imports
retain facts through the same trigger. Production insert and retention costs
are unmeasured.

`scene_stream_cleanup`
keeps the complete `recipients`, `recipients_resolved` bit and guarded
`recipient_cursor`. Each Social acceptance advances one cursor under the
current claim token, so a bounded pass resumes after its accepted prefix.
`notification_started` commits before the first acceptance; later key regeneration
cannot suppress an unfinished expiry suffix, including an uncheckpointed acceptance.
Social deduplicates by recipient, kind and event identity. Reset-to-revoke
conversion retains the complete recipient set and starts the new kind at zero.

Existing credentials without a saved admin key can recover a unique exact
current or retained binding, including after credential deactivation and scene
retirement. Scenes retired before binding capture existed and overwritten
pre-cutover grant history may have no exact recovery evidence. Existing scalar
cleanup recipients are preserved while remaining authority classes resolve;
an existing scalar value alone never marks the snapshot complete.

Credential issuance has no per-place limit, as upstream; historical imports
preserve creation times. Whether to bound it is open next work in the
[streaming notification ADR](docs/adr/2026-11-21-streaming-notification-recipients.md).

## Stream state reconciliation

The streaming job (`comms-streaming-ttl`, each 60 s) makes the `streaming`
flag of `social.scene_stream_access` agree with LiveKit when a webhook was
lost. One pass reads at most 20 streaming credentials (flag up, no stream: a
lost `ingress_ended`), then at most 20 idle ones (flag down, the ingress
publishes: a lost `ingress_started`), each kind the ones checked longest ago
on its own partial index: `scene_stream_access_reconcile_idx` (`WHERE active
AND streaming`) and `scene_stream_access_reconcile_idle_idx` (`WHERE active
AND NOT streaming`). Each row read is one LiveKit `ListIngress` call and one
update of `streaming_checked_at`.

Workload: active credentials are one for each place with a key, hundreds at
most; streams live at once are tens. A streaming credential is read again
within `ceil(streaming / 20)` minutes and an idle one within
`ceil(idle / 20)` minutes: the idle keys do not delay a live stream.

An existing database gains the idle index from the object pass of `catalyst
schema migrate` (a new name, built in the migrate transaction on a table of
hundreds of rows); no step exists and no index is replaced.

## Player report intake workload

The player report intake (the node area `/report-user`,
`services/catalyst/comms/src/gatekeeper/reports.rs`) serves a human writing a
handful of rows into `social.player_reports` and
`social.player_report_evidence` (`schemas/40_social.sql`). The Sites report
form (`/report`, `apps/sites/src/data/lib/catalyst/landings/report.ts`) posts
to `/comms/reports/players`, which the node does not serve, so the intake has
no caller in this tree; pointing the form at
`/report-user/api/reports/players` is the next work. The order is
slots first, report last, so the tables share no FK: a presign inserts one
to five evidence slots under a fresh report id (`report_id`, `evidence_key`
`<position>-<sanitized filename>`, `reporter_address`, the declared type and
size, the client address bucket `source_key`) in one transaction; each
evidence `PUT` (at most 5 MiB, the node's cap and half the form's 10 MB;
exactly the declared size, the declared type in the header and a first bytes
that match that type) claims the slot under its row lock (`content_hash` and
`uploaded_at`, set only while they are empty) and then stores the bytes in
the shared hash-addressed blob store; the filing locks the slots
(`FOR UPDATE`), checks every planned key is claimed with its bytes in the
store and inserts the `player_reports` row (`status`
`open`, `evidence_keys` the slot keys in order). Volume is a few reports a
day; every statement of these three steps is a primary-key read or write,
beside the limit counts below. The moderator read
(`GET /api/reports`, the moderator token or a listed moderator wallet) lists
filed reports newest first (`player_reports_created_idx`), optionally for one
reported wallet (`player_reports_reported_idx`), and loads their evidence
rows with one `= ANY` by report id, in `evidence_keys` order (50 reports a
page, at most 200, so one answer holds at most 1,000 evidence rows); the
evidence bytes come from the store by `content_hash`, as a download the
browser neither sniffs nor runs (`nosniff`, `Content-Disposition:
attachment`, `Content-Security-Policy: sandbox`).

Limits, each checked under a per-reporter transaction advisory lock so two
concurrent requests cannot both pass: a wallet files at most 5 reports per
rolling hour (`REPORTS_PER_HOUR`, counted on `player_reports_reporter_idx`;
the presign refuses early and the filing refuses again, both `429`; a person
writes each report by hand, and five an hour is above the node's volume of a
day), and holds at most 25 unfiled slots minted in the last 24 hours, the
evidence of one hour's reports
(`PENDING_SLOTS_PER_REPORTER`, counted on
`player_report_evidence_reporter_idx` against `NOT EXISTS` of the report
row; `429` at presign). Slots older than that window no longer count, so an
abandoned form never locks a wallet out for good.

A fresh key is a new wallet, so the wallet limits alone bound nothing. Each
client address (the one `serve` pins to the socket peer or takes from a
trusted proxy, IPv6 by its /64) therefore has two budgets that no key
escapes, both buckets that refill over a day, held in the memory of each
`serve` process: 100 presigned slots (`SOURCE_SLOTS_PER_DAY`, four wallets'
pending quotas, for the people one address stands for) and 500 MiB sent to
the store (`SOURCE_KIB_PER_DAY`, those slots filled once at the file cap;
every `PUT` of the declared size and type spends its size, also one the slot
then refuses). Both refuse with `429`.

A sender with many addresses has as many budgets, and a process that
restarts forgets them, so one bound holds for the whole node, and each
client address bucket has a share of it. Workload: one more read per
presign, after the wallet quotas and the address budget pass: the sum of
`greatest(declared_size, 262144)` over the slots that count, for the node
and, as a `FILTER` of the same statement, for the presign's `source_key`. A
slot counts while it holds a file and is younger than 24 hours (a range read
on the partial index `player_report_evidence_uploaded_idx`), or while it
holds none and is younger than 15 minutes (`RESERVATION_MINUTES`; a range
read on `player_report_evidence_created_idx`); a normal day has a few rows
in both. The first `PUT` of a slot adds one lock and no read. The 15 minutes
are a policy, not a measurement: the form sends its files right after the
presign, and five files at the cap in that time need less than 230 kbit/s.
Invariants: the presign takes one transaction advisory lock
(`player-report-evidence:node`) before the sum and holds it over its
inserts, and the first `PUT` of a slot takes the same lock before its claim,
so every `serve` process counts the same rows and no two requests pass
together; the claim is refused (`410`) when the slot is older than the 15
minutes on the statement clock read under that lock, so a slot that left the
sum never takes a file; a slot takes one body of its declared size (below),
so the stored bytes of the slots created in any 24 hours never pass the sum;
the sum plus the new slots never passes `REPORT_EVIDENCE_DAILY_MIB` (default
2,048 MiB; the value is the operator's policy for the store space reports
may take in a day, not a measurement; 0 accepts no evidence); the slots of
one address bucket plus the new ones never pass that address's share, a
sixteenth of the bound (`NODE_SHARE_DIVISOR`; 128 MiB at the default, the
evidence of one wallet's hour) and at least one report's files at the cap
(`NODE_SHARE_FLOOR_BYTES`, 25 MiB), so fewer than sixteen addresses never
close the intake to another one (a policy, not a measurement); the sweep
deletes no slot younger than the 24 hours; each slot counts for at least
256 KiB (`NODE_SLOT_FLOOR_BYTES`), so each of the two ranges holds at most
the bound divided by that floor (8,192 rows at the default), which is the
most the sum reads. The node lock is the last lock a request takes: after
the reporter lock in a presign, after the slot's row lock in a `PUT`. At the
bound or at the share a presign answers `429` and keeps the address's
spend. Filed reports keep their evidence without a time limit: no code moves
a report out of `open`, so no retention rule exists yet.

`source_key` is the bucket key of the presign's client address and nothing
more of the request: an IPv4 address as it is, an IPv6 address cut to its
/64, empty when `serve` has no address. Only the sum above reads it; no
route returns it. Each presign clears it on up to 100 slots that hold a file
and are older than the 24 hours (oldest first on the partial index
`player_report_evidence_source_idx`, `FOR UPDATE SKIP LOCKED`), and a slot
without a file loses it when the sweep below deletes the slot. So a key
stays for 24 hours and then until the next presigns; a node that receives no
presign clears nothing. The step `0046_player_report_evidence_source_key`
adds the column; the slots from before it keep `NULL` and count for the node
and for no address.

Each presign then deletes up to 100 unfiled slots older than the 24 hours
(`SWEEP_BATCH`, twenty presigns' worth), oldest first on
`player_report_evidence_created_idx`, so the store's collector frees their
bytes. It locks the slots it takes with `FOR UPDATE SKIP LOCKED` and deletes
them in a second statement that checks `NOT EXISTS` of the report row again:
a filing holds its slots' locks until its report row is committed, so the
sweep never deletes the evidence of a filed report. The scan passes the
slots of filed reports older than the window (one primary-key probe each),
which at a few reports a day stays a small range. A report not filed within
the 24 hours is gone: its `PUT` and its filing answer `404`.

Invariants: a slot's `reporter_address` is the wallet that signed the
presign and never changes; an evidence `PUT` and the filing are refused for
any other signer (`403`), and once the report row exists (`409`); a filing
names exactly the presigned keys, all uploaded, so a filed report has
complete evidence; the reason is one of the form's five values and the texts
keep the form's 500-character limits; a slot takes one body: the claim sets
`content_hash` only while it is empty and only the claiming `PUT` writes to
the store, the same bytes again answer `200` (`409` until the first write
ends), other bytes answer `409`, and a store that fails clears the claim, so
the slot takes a `PUT` again in its 15 minutes. Slots whose client never files are deleted by the sweep
above; the queue reads filed reports only. The
bytes are content-addressed and rooted by `content_hash`
(`services/catalyst/storage/src/gc.rs`), so two reports attaching the same
file share one blob and a report's deletion never removes bytes another one
references.

## Sites pairing sessions workload

`explore_api.pair_sessions` (`schemas/11_explore_api.sql`) holds the phone
pairing sessions of Sites (`/auth/pair/:session` and `/internal/pair`,
`apps/sites/src/data/lib/auth/pair-store.server.ts`), so a create, the phone's
complete and the desktop's polls may land on different Sites replicas behind
the gateway's round-robin `sites` upstream. Sites is the only reader and
writer, through its catalyst pool (`CATALYST_DATABASE_URL`, shared with the
places reads); the node never touches the table. It sits in `explore_api`
beside the other explorer sign-in surface tables and shares their lifecycle:
rows are disposable, and a restore may lose them.

Inputs: a desktop creates a session (rate-limited per client IP to 30 in five
minutes, in each Sites process), polls it every few seconds, and the phone
completes it once with a signature. One row per session: id (16 random bytes,
base64url), the sha256 of the 32-byte poll token (the token itself is handed
to the desktop once and never stored), the ephemeral address, its expiration
and the message to sign, the creation and expiry instants and, once
completed, the signer and signature. A few hundred bytes a row; at most 500
live rows by design.

Transitions, each one statement against the database clock (`now()`):
create takes `pg_advisory_xact_lock(hashtextextended('sites-pair-sessions',
0))`, deletes the expired rows, and inserts only while fewer than 500 rows
remain, so concurrent creates on several replicas never exceed the cap and
never evict a live session; complete is `UPDATE ... WHERE completed_signer IS
NULL AND expires_at > now()`, so exactly one phone wins (`already` for the
others, `expired` or `missing` after a lookup); poll reads the row by id,
compares the token's sha256 to the stored digest in constant time, and
releases a completed session by deleting it with `RETURNING`, so one poll
receives the signature; cancel deletes by id and token digest. Expired rows
are deleted by the next create, and by a poll or complete that finds one;
no job sweeps them, so between creates they stay bounded by the creates of
the last five minutes. No secondary index: every read is by primary key and
the sweep and count scan at most a few hundred rows.

Without a catalyst database (`CATALYST_DATABASE_URL` and
`PLACES_PG_COMPONENT_PSQL_CONNECTION_STRING` unset), Sites keeps the sessions
in its own memory with the same rules, like the places reads fall back to the
API; that mode serves one process only, so a deployment with several Sites
replicas sets the database URL. The bootstrap defines the table; an existing
database gains it from the object pass, so no step exists.

Before exposing writers, a Social-writing serve process scans active native
credentials with missing admin keys in bounded UUID batches, decodes their
canonical rooms with the existing codec, and saves exact live world identity
bindings under world/identity locks. Read-only Social replicas skip this write.
The upgrade requires stopping old writers and finishing offline imports before
the coordinated startup, so identities cannot retire before this backfill.
Noncanonical imported rooms and scenes already retired before the upgrade
remain outside exact recovery; pending authority stays retryable where available.

## Content item history coverage

The sync leader proves, per item type, that the node holds every wearable and
emote deployment its peers offer. The proof lets a caller treat a missing item
as absent from the node's peers, as observed when the last full pass started.
It never proves global absence. Without a current proof, a missing item is
unknown.

Workload and invariants:

- Job `item-history-replay` runs in the process that holds the `sync` lease,
  after the bootstrap. It doesn't run without leases
  (`JOB_LEASES_ENABLED=false`), without a sync worker, on a node with
  `CREATE_WRITES_ENABLED=false` (no builder write reads the coverage there),
  or when `SYNC_ENTITY_TYPES` leaves out both `wearable` and `emote`.
- Each pass reads every peer's `/pointer-changes` filtered to
  `entityType=emote&entityType=wearable`, ascending by `local_timestamp`, from
  `SYNC_FROM_TIMESTAMP_MS`. It pages by the `from`/`lastId` keyset, one request
  at a time per peer, `SYNC_ITEM_REPLAY_PAGE_PAUSE_MS` apart (default 200, 50
  to 1000). Up to `SYNC_ITEM_REPLAY_CONCURRENCY` peers (default 8, 1 to 32)
  are read at once, each from its own checkpoint.
- For each page, one batched probe of `content.deployments`
  (`deployments_entity_id_key`) finds the entities the node doesn't hold. Only
  those go to the leader's deployer, which applies its download and flush
  limits. A second probe after the drain counts every entity still missing,
  every record that doesn't parse, and every implausible timestamp as debt.
  A recorded failure in `content.failed_deployments` is debt, not
  acceptance. A page that doesn't advance the keyset also adds debt and ends
  that peer's walk. So does a page that still fails once its retry wait
  (5 seconds, doubling) passes 5 minutes, after about 5 minutes of retries,
  while the other peers go on: the pass completes with debt, and a later pass
  reads that peer again.
- The replay never reads or writes `content.server_sync_cursors`,
  `content.processed_snapshots` or the sync properties in
  `content.system_properties`. Existing deployment rows are never rewritten.
- A pass starts `SYNC_ITEM_REPLAY_INTERVAL_SECS` after the previous one
  started, or as soon as it ends when it took longer (default 1200, 20
  minutes). The setting takes 0, which turns the replay off and leaves item
  coverage unknown, or 600 to 1440; the node refuses to start with any other
  value. A pass never starts while another runs.
- Every pass starts from the floor again, so a deployment a peer commits
  after a pass read past it is recovered by the next pass. Coverage stays
  continuous while the next pass completes within 30 minutes of the previous
  start: the larger of the interval and a pass, plus a pass, must fit in the
  30-minute staleness window. A source takes about 2 minutes at the default
  pause and 4.5 minutes at the largest, and a pass that reads every source at
  once lasts about as long as its slowest one. With more sources than
  `SYNC_ITEM_REPLAY_CONCURRENCY`, a pass lasts about as many source walks as
  each reader takes in turn. At the default pause and 1200 seconds a pass of
  one source walk per reader leaves about 8 minutes for a slow pass, and
  coverage stays continuous up to five walks per reader (40 sources at the
  default concurrency); at the smallest interval, up to seven. When a
  completed pass is longer than that allows, the replay logs a warning with
  its length and the number of sources, and readers get `Stale` for part of
  every cycle.
- Passes stay full. A pass that read only past the previous pass's newest
  `localTimestamp` would be cheaper, but it would date its proof from a start
  it didn't reread: a deployment a peer commits late, with a timestamp below
  where the previous pass stopped, would stay hidden under a fresh proof.
  Coverage measures freshness from the start of a pass that read the whole
  history, so the replay rereads it.

`content.item_history_replay` holds one row: the pass in progress, with its
scope (algorithm, sorted peer set, sorted item types, history floor), its
start and the operator's stop switch.

`content.item_history_replay_peers` holds one row per peer of that pass: the
keyset to resume at, whether its walk is finished, its debt and the newest
`localTimestamp` it read. Workload: as many rows as sources (tens at most),
each updated once per page of its peer (at most about five times a second at
the smallest page pause), all replaced when a pass starts and deleted when it
completes. Invariants:

- every row belongs to the pass in progress: its `pass_started_at` is the
  pass row's, and the rows name exactly the pass's peers;
- a row moves only forward: each checkpoint and each finish is a
  compare-and-set on that peer's previous checkpoint, and a finished row
  changes no more;
- the pass completes only when every row is finished, in the transaction
  that writes the coverage row (the rows' debt summed, their newest
  `localTimestamp`) and clears both tables.

A restarted or new leader resumes a recorded pass of the same scope whose
rows name exactly its peers, under its original start, each peer from its own
checkpoint. Otherwise it starts a new pass: it deletes the coverage row of any
other scope and replaces the peer rows.

`content.item_history_coverage` holds one row: the last completed pass, its
scope, start, completion, debt, newest `localTimestamp`, and the lease session
that wrote it (`lease_namespace`, `lease_pid`, `lease_backend_start`). The
writer replaces it in the transaction that closes the pass; the next pass
records its own start when it begins reading.

Every checkpoint is one statement conditioned on `pg_locks` showing the
advisory lock `(hashtext(namespace), hashtext('sync'))` granted to the
writer's lease session. A pass's start and its completion each write in one
transaction whose first write is so conditioned, and roll back when it isn't.
The coverage row records that session's pid and
`pg_stat_activity.backend_start`.

Reader: `content::sync::item_coverage::item_history_coverage(conn,
entity_type)` runs one statement: the coverage row joined to the lock's live
holder. It answers `Covered { as_of }` (the pass start, UTC) only when all of
these hold. Otherwise it answers `Unknown` with the reason:

| Condition | Unknown reason |
| --- | --- |
| A coverage row exists | `NoRecord` |
| `algorithm` is the reader's `ALGORITHM` (1) | `Algorithm` |
| `entity_types` holds the type | `ExcludedType` |
| `history_floor_ms` is 0 | `HistoryFloor` |
| `debt` is 0 | `Debt` |
| The live holder's pid and `backend_start` equal the recorded ones | `OwnerMismatch` |
| The pass started at most 30 minutes ago (`STALE_AFTER`) | `Stale` |

`OwnerMismatch` covers a lost lease, a takeover by another process, and a
binary that writes no coverage, at once and regardless of age. A caller that
reads entities in the same `REPEATABLE READ` transaction reads them from the
snapshot the answer was taken in.

Roles: the sync leader and every reader (the builder's third-party URN check)
must connect as the same database role, or the readers' role must hold
`pg_read_all_stats`. PostgreSQL shows a role without it the `backend_start`
of its own role's sessions only, so a reader of another role reads every
coverage as `OwnerMismatch` (test
`a_reader_connected_as_the_leaders_role_sees_its_coverage_and_another_role_does_not`).
The lease and the reader's check use the database session's pid and start
time, so the node must reach PostgreSQL directly or through a pooler in
session mode: a transaction-mode pooler hands one server backend to several
clients and breaks the advisory lease itself.

A process that serves unsynced with an empty `SYNC_SOURCE` (an island or a
journey node) holds the whole of its content.
`SyncStatus::is_own_content_authority` is true only there, and that process
needs no replay.

To stop the replay without a restart, run
`INSERT INTO content.item_history_replay (stopped) VALUES (true) ON CONFLICT
(id) DO UPDATE SET stopped = true`. To resume it, set `stopped` to false. The
replay checks the switch before each page. The operator console's sync pause
holds it too. A pass held for more than 30 minutes completes stale.

Cost, measured on November 20, 2026 against the public
`peer.decentraland.org` with one sequential client: the whole item history was
160 pages of 500 deltas (79,702 deltas: 78,539 wearable, 1,163 emote),
80,888,104 response bytes and 101.7 seconds. The median page took 0.44 s and
the slowest 16.9 s. Every pass fetches every page again: the probe before
download skips only the entities the node holds, not the pages. A pass on a
node that holds everything adds about 32 seconds of page pauses, so it takes
about 2 minutes and downloads no entity. Estimated from the measurement, the
daily `/pointer-changes` traffic pulled from each source catalyst is:

| `SYNC_ITEM_REPLAY_INTERVAL_SECS` | Passes a day | Traffic a day | Requests a day |
| --- | --- | --- | --- |
| 600 (smallest) | 144 | about 11.6 GB | about 23,000 |
| 1200 (default) | 72 | about 5.8 GB | about 11,500 |
| 1440 (largest) | 60 | about 4.9 GB | about 9,600 |
| 0 (off) | 0 | 0 | 0 |

A builder node that syncs from several catalysts reads each of them in every
pass, so its total is that times the number of sources. A content mirror
without creator writes runs no pass. The page pause changes the
pass length, not the traffic. Entity downloads on a node that lacks items
aren't measured here.

## Shop reconciliation and availability sweeps

The broker purchase, NAME transfer and escrow-action receipt workers read up
to 100 unsettled rows per chain and pass, the escrow release worker 50 due
grants, the credit-revocation worker 20 unfinished revocations per chain,
and the availability watcher 500 distinct pending item keys. A pending
receipt, malformed grant or unknown mirrored item remains an obligation;
it must not permanently occupy a bounded query's first page.

`shop.worker_progress` stores each worker's position and a frozen upper key
for its current sweep, scoped by chain where applicable. The workers use
indexed bigint ids, credit hashes, or `(contract_address, item_id)` pairs
without converting indexed columns to another type. Selection and cursor
advance share a short transaction under the progress row's lock. Chain
calls, release attempts and item observations run after that transaction
commits. A crash after selection defers that page until the next sweep;
it does not delete work, spend an attempt or mark a receipt successful.
The item watcher also freezes the largest request identity and excludes
later request ids even if their item keys sort inside the lexical range.
Revocations freeze a database clock cutoff and exclude rows created after
it; their sole enqueue path uses the database `created_at` default and does
not backdate new work. A transaction already open at that cutoff can still
commit an earlier-dated row, which is revisited on wrap if its key was
passed. Newly started transactions cannot extend the cohort. New arrivals
outside these bounds wait for the next sweep, so continuous arrivals
cannot indefinitely delay retry of a blocked prefix. Rows that
commit or become due behind the position are also revisited after wrap.
The existing status, attempt limits, settlement grace and observation
timestamps keep their meanings. Existing idempotent writes and job leases
still govern effects; the sweep cursor is not an external-call lease.

The table has no foreign keys to individual obligations: completed or
deleted source rows may disappear between pages. An empty remainder ends
the cohort and starts another. Its size is one row per worker and chain,
not one row per obligation. The schema object pass installs the new table
from the bootstrap definition. The credit worker uses `credits.revocations_chain_hash_idx`
on `(chain_id, credit_hash)` for both its upper bound and each hash-ordered
page. If new arrivals greatly outnumber rows eligible for an ongoing sweep,
the page query can instead use `credits.revocations_due_idx` to select just
the rows created on or before the sweep's fixed start time, then sort those
hashes. Both indexes contain only pending and sent rows. The partial index adds write
work when revocations enter or leave those states. See [the measured query
plans](METRICS.md#credit-revocation-sweep).

### Recorded escrow actions and NAME transfers

`shop.escrow_actions` and `shop.name_transfers` record each transaction
before it is broadcast (`shop/src/checkout/recorded.rs`), as
`shop.broker_purchases` does. Workload: one row per escrow reclaim or
release and per NAME transfer out of custody, written by the admin routes,
the credits escrow release worker and the admin grant routes; the reconciler
reads the due `sent` rows (the sweep above, through the existing
`*_unsettled_idx` partial indexes) and updates them by primary key.

Invariants:

- The record (`status` `pending` to `sent`, with `tx_hash` and `signed_tx`)
  is fenced on the row still being `pending` with no `tx_hash` and its
  `updated_at` still the caller's claim time. A caller whose row another
  caller re-armed since records nothing and sends nothing. A failure before
  the record marks the row `error` under the same fence; after it, the row
  stays `sent`.
- An action without an idempotency key is inserted `pending` first, so it is
  recorded before its send too.
- The reconciler re-sends a `sent` row's `signed_tx` and never signs a new
  transaction for it. A look that finds the transaction can never mine (a
  finalized transaction holds its nonce, and neither its receipt nor the
  transaction is found) sets `dead_seen_at` once, from the database clock;
  a look that finds it alive clears it. When a look at least ten minutes
  after the first agrees (both timed by the database clock, so replica clock
  skew cannot shorten the gap), and the transaction was recorded
  (`recorded_at`, set with each record) at most seven days earlier, the row
  goes back to `error` with `tx_hash`, `signed_tx` and `recorded_at` cleared
  and the hash appended to `released_tx_hashes`. A row without `signed_tx` (recorded before these
  columns) is settled from its receipt alone and never released.
- Every reconciler transition is fenced on `status = 'sent'` and the
  `tx_hash` the pass read, so an overlapping pass during a lease takeover
  never settles or releases a row that now holds another transaction.
- The re-armed claim checks `released_tx_hashes` before signing: a released
  transaction with a successful receipt is recorded again (`sent`) instead
  of sending another.
- A NAME transfer's `error` row is re-armed only by a request for the same
  `registrar`, `token_id` and `to_address`; another request with that key
  is refused.

Checkout writes `shop.usage_grants` on one more edge. The credits release
worker (key `release:grant:{id}`) and the admin grant release (key
`admin:release:{escrow_ref}`) mark a grant `released` once its release is
sent, fenced on that `shop.escrow_actions` row still being `sent` or
`confirmed`: a release released as dead between the send and the mark leaves
the grant `active`. The statement that releases a dead escrow `release` row also sets
that grant (matched by that key and by its `collection` and `token_id`) from
`released` back to `active`, so the worker releases the item again under the
same key. A dead reclaim leaves its grant `revoked`; the admin reclaim
resumes from there with its own key.

The object pass creates the index in the migration transaction, which blocks
writes to `credits.revocations` until commit. On a busy database it can be
built before migration using the schema definition:

```sql
CREATE INDEX CONCURRENTLY revocations_chain_hash_idx ON credits.revocations
    (chain_id, credit_hash) WHERE status IN ('pending', 'sent');
```

Verify the definition and `pg_index.indisvalid` before running migrate.
The object pass checks its name. Drop an invalid index before retrying.

### Credit revocation sends

The `credits-settlement` job is leased, but two passes can overlap while a
lease changes hands or a pass outlives its lease, and both can read the same
`credits.revocations` page. The row itself is therefore the send's claim.
Invariants:

- A `pending` row is sent only after its signed transaction is recorded:
  one `UPDATE` sets `status = 'sent'`, `tx_hash`, `signed_tx` and `sent_at`
  `WHERE credit_hash = $1 AND status = 'pending'`. The pass whose update
  matches no row sends nothing, so overlapping passes broadcast one
  transaction per row. A failure before the record notes `last_error` and
  spends an attempt, fenced on `pending`.
- Every later write is fenced on `status = 'sent' AND tx_hash` as the pass
  read them: `confirmed` and `failed` from the receipt, error notes, the dead
  look and its release. A stale pass cannot move a row backwards, and a
  reverted receipt of another hash cannot overwrite a confirmed row.
- A `sent` row without a receipt re-sends `signed_tx`. A send that can never
  mine (a finalized transaction holds its nonce, and neither receipt nor
  transaction is found) is noted in `dead_seen_at` (`COALESCE`, the first
  look kept); a look that finds it alive clears it. Only a second dead look
  at least 600 s after the first returns the row to `pending`, clearing
  `tx_hash`, `signed_tx`, `sent_at` and `dead_seen_at`, and the next pass
  signs a new transaction. A send recorded more than 7 days ago is never
  released (nodes may prune their transaction index); each dead look at it
  spends an attempt, so it leaves the sweep at the attempt limit and keeps
  `sent` with a `last_error` for manual reconciliation.
- A failed send of recorded bytes, re-sends, finality waits and dead looks at
  a recent send spend no attempt, so a recorded row stays in the sweep until
  its receipt settles it; a failed send after the record still notes
  `last_error` (fenced on `sent` and `tx_hash`). A receipt read error spends
  one, as do recorded bytes that cannot be re-sent (not hex, or hashing to
  another hash than `tx_hash`), so such a row leaves the sweep at the limit.
- A row sent before migration `0096` has no `signed_tx`; it is polled for its
  receipt only. If its transaction was dropped it stays `sent`: once a block
  explorer shows no transaction at that hash and the relayer's finalized
  nonce has passed it, reset the row by hand so the next pass signs again
  (`revokeCredits` of an already revoked hash is a no-op on chain):

  ```sql
  UPDATE credits.revocations
     SET status = 'pending', tx_hash = NULL, signed_tx = NULL, sent_at = NULL,
         dead_seen_at = NULL, attempts = 0,
         last_error = 'manual reset: recorded send never mined',
         updated_at = timezone('UTC', now())
   WHERE credit_hash = '<credit hash>' AND status = 'sent'
     AND tx_hash = '<dropped tx hash>' AND signed_tx IS NULL;
  ```

The writes are single-row primary-key updates on the rows the page read; the
three nullable columns add no index and no rewrite.

Escrow reconciliation applies its missing-grant `NOT EXISTS` predicate
before `LIMIT 500`. Any grant with that reference satisfies the check. Catalogue
and rental pages count their filtered set independently of page offset in
the same SQL statement. The count remains present even
when the page is empty. Both sides therefore use one snapshot and one
filter definition. Production query latencies and cardinalities for these
repairs remain unmeasured.

## Wearable and emote ownership workload

The shop's ownership reader (`services/catalyst/shop/src/market/owned_items.rs`)
answers who holds which collection item from the nft index's fold, `shop.nft`,
which the shop writes itself; it reads no other area's table. Readers:
profiles and the Registry's profile batches (`/lambdas/profiles`, `POST
/profiles`), the wearable and emote lists (`/lambdas/users/{a}/wearables`,
`/emotes`, `/lambdas/collections/*-by-owner`), the explorer backpack,
`/v1/users/{a}/wearables` and `/emotes`, outfits, the `/v1/orders` owner
guard, the wearable and emote pages of `/v1/nfts` and, where the node walks
the NFT index, `/v1/owners`. Content deployment
validation does not read it: it checks ownership by RPC at the entity's block
and `shop.usage_grants`.

Readiness, read on the cursor (`shop.chain_cursor`, `indexer = 'nft'`) in the
same `REPEATABLE READ, READ ONLY` transaction as the rows, so a rewind that
commits in between is never half-seen:

- complete: `full_history` and `folded_block` set. A reorg rewind and an
  unpublishable fold clear `folded_block`; only a pass that reaches the head,
  folds and publishes sets it, and a rewind deletes the fold's rows in the
  transaction that clears it. `shop.nft` changes only in a fold's commit
  (one transaction per network) and in a rewind, so a reader never sees half
  a fold, and a complete cursor holds while the next pass has advanced
  `last_block` past `folded_block`. A fold that still owes a late
  collection's backfill is unpublishable: it holds that collection's tokens
  transferred since the walk took it in and not its earlier ones. Its
  transaction clears `folded_block` and `folded_at` with its rows (the
  count of owed backfills is read in it, and the cursor's update is its last
  statement), so those rows are never read as complete, whatever stops the
  pass afterwards; the pass that finishes the backfill folds and publishes
  again. A fold that owes nothing leaves the marker to the pass, which sets
  it, or clears it when the pass is held short of the head or past the
  publish lag, in a later statement after it reads the chain head again:
  until then, and until the next pass folds when that read fails, the new
  fold's rows are read under the previous marker and its `folded_at`. They
  are later transfers of the same complete walk. Profiles need complete
  on the networks their items name; an incomplete one fails the read (the
  404 of a failed lookup, or a Registry batch left out and counted).
- fresh: complete and `folded_at` within 30 minutes. Every other reader needs
  it on the networks it reads (wearables both, emotes Polygon), and the lists
  also need the items mirror's complete pass (`shop.mirror_state`); otherwise
  they answer the `nft-index` envelope. Where the node walks the NFT index,
  `/v1/orders` and `/v1/orders/open-by-items` read their legacy orders and
  backed v3 listings on the same book snapshot (see "Legacy Marketplace
  orders"). The v3 proof uses the published land-authz fold for LAND and
  Estates and the published NFT fold for other tokens. Nodes using the
  configured graph for legacy orders use that same proof for v3 listings.
  The Graph legacy leg tests raw seconds and milliseconds in disjoint
  ranges in the same filter for pages and counts, using one request clock.
  Both routes emit `x-listings-owner-check: checked`.

Queries, all bounded by one owner, one batch, one item or one v1 collection:

- an owner's copies: `shop.nft` by `owner` (`nft_owner_idx`), joined to
  `shop.items` by `(network, contract_address, item_id)` on Polygon and to
  `shop.collections` and `shop.items` by URN (the collection's URN and the
  Issue log's `wearable_id`) on Ethereum; memoized 30 s per owner and
  category. A request opens one snapshot: the gate is checked on it every
  time, the rows are read on it, and a memoized answer runs no query after
  the gate;
- the profile batch: up to 128 profiles' `(owner, URN)` pairs unnested, v2
  pairs joined to `shop.nft` on `(network, contract_address, item_id)` and
  `owner`, v1 pairs through `shop.collections.urn` and `wearable_id`, newest
  transfer first (`transferred_block`, `transferred_log` descending);
- the orders guard: the shared open-trades query reads ownership by the
  exact contract and token primary key and checks for newer transfers
  with the per-token event index. Readers use the published snapshot on
  any node that serves the route;
- `/v1/owners`, one item's held copies: the item is resolved first from
  `shop.items` and `shop.collections` by its primary key on each network
  whose catalogue names it, in the scope of the `/v1/nfts` collection
  candidates. As the subgraph reader does, the first network (Ethereum, then
  Polygon) whose page holds copies answers that page and its own total. A
  page past every network's copies keeps the total of the first network that
  holds any. A Polygon item's page walks the primary key's token range
  `[item << 216, (item + 1) << 216)`. The token order within an item is its
  issue order, so the page reads `first + skip` rows instead of sorting every
  copy. An Ethereum v1 item's page reads its collection's tokens with the
  item's `wearable_id`, by `issued_id`, so it is bounded by one v1 collection
  rather than one item. The total is the same predicate counted up to 5,000,
  or 25,000 for a deeper window. The snapshot takes the reads' statement
  bound first. Then, for both networks, it needs the NFT folds fresh and
  acknowledged by their publication, the items' proof, and the collection
  membership the lookup joins (`catalogue::require_collections_on`: the
  native catalogue's publication, or the collections mirror's complete pass).
  On a lean seed (3.3M tokens, one Polygon item of 100,030 copies;
  PostgreSQL 17, warm cache), the item's first page took 0.05 ms and its
  deepest page (`skip` 24,900) 6.1 ms. Its total took 1.0 ms capped at 5,000
  and 4.8 ms at 25,000. Ordering the same item by `issued_id` over
  `nft_item_idx` sorted every copy in 37.5 ms. A v1 wearable of 2,000 copies
  in a 40,000-token collection took about 5.6 ms for its page and its total.
  One of 5,000 copies in a 200,000-token collection took 13 to 14 ms for its
  first page, its deepest page and its total. A partial index on
  `(network, contract_address, wearable_id, issued_id)` would make the v1
  page a range walk too if a larger collection ever needs it.

Measured on a seeded database (3.0M Polygon tokens over 100,000 items with a
skewed popularity, 300,000 owners of whom 20 hold about 30,000 tokens each,
200,000 Ethereum v1 tokens and 300,000 names; PostgreSQL 18, warm cache):

- the profile batch: each `(owner, URN)` pair is a `BitmapAnd` of
  `nft_owner_idx` and `nft_item_idx`; 128 owners by 10 URNs took 220 ms, one
  profile of 10 items 17 ms, and a 30,000-token owner wearing the ten
  most-held items 21 ms. An index on `(owner, network, contract_address,
  item_id)` cut those to 22, 0.2 and 0.9 ms, but at 442 MB against
  `nft_owner_idx`'s 55 MB, and it made the planner read a 30,000-token
  owner's inventory in 1.35 s instead of 89 ms, so it was not added;
- an inventory read: 89 to 99 ms for a 30,000-token owner, 0.2 ms for a
  typical one;
- `/v1/nfts`: an owner's `category=wearable` page 95 ms and its capped total
  131 ms for the 30,000-token owner, under 1 ms for a typical owner (with the
  names leg when no category is named).

A LAND or estate `/v1/nfts` page on a configured NFT walker reads the LAND
publication and any required NFT publications in one repeatable-read snapshot.
An order-dependent LAND or estate page also uses this snapshot on a node
that reads publications without running the walkers. The sale filter joins
backed v3 listings and open legacy orders before counting and paging. An
order-dependent NAME page uses the published NFT and trade sources on its
page snapshot. These pages require every order projection they read to be
acknowledged by its NFT publication, plus the NFT ownership rows for
collections and NAMEs. The schema object pass adds the `nft_order` write
and cursor triggers. After an upgrade, the next NFT publication establishes
the order proof, including on an empty network. Until then, order-dependent
reads that need that projection return `nft-index`.
A mixed non-walking page checks its optional LAND and NAME publications
on that same snapshot. Polygon-only filters leave out Ethereum registries
and keep the requested Polygon collections.
Both owner searches and ownerless catalogue pages read the collections, NAME
and LAND sources that their filters can include. This includes unfiltered
browsing, search, sale filters and sorting. A missing required publication returns its source's 503
for the whole page. The rental-status filter, page, count, estate members,
rental listings and open order enrichment all use the same snapshot. An empty
rental filter result is returned only after the publication checks.

An owner filter that includes LAND also reads the Rentals publication for its
Ethereum chain. On Sepolia the raw history uses the `rentals_sepolia` cursor
and `sepolia` rental events. Signed listing enrichment also requires the
`rental_listing_generation` row in `shop.worker_progress` to match that
cursor’s owner generation. A newly attached catalogue writer refolds the
existing archival events before publishing signed listing statuses.
It finds the wallet's candidate rents with `rental_event_lessor_idx` and the
latest published rent or claim per asset with `rental_event_asset_idx`.
An unclaimed rent counts past expiry while the venue owns the token and the
rent covers its latest transfer into custody. Each event query stops at its
source's published height. Owner pages can use the last fresh Rentals fold
while the walker processes a newer window. A published claim ends the rental
match immediately. Direct ownership becomes visible when LAND publishes the
transfer back. Before routing owner inventory to a walker, check
`fullHistory` and `ready` for `ethereum` or `sepolia` at
`GET /signatures-api/v1/rentals-index` on that node. If Rentals has yet to publish
through a transfer into the venue, the owner page returns the `rentals-index`
503. Both page and count include these assets, and the NFT still reports its
on-chain owner.

The `/v1/nfts` page without an owner reads each source's first `first +
skip` rows under the filters and the sort, then sorts and pages their union,
which always holds the window of the whole set. Each collections and names
source walks `nft_mint_order_idx` (`(network, minted_at DESC) WHERE owner IS
NOT NULL`; an incremental sort orders the ties by contract and token) with
nested-loop lookups of the item, the collection and the legacy order. A read
that keeps only listed rows (`isOnSale=true`, a price bound) draws its
candidates from the tokens with an open legacy order or v3 listing
(`on_sale`, materialized once) and still applies the order filter, so it
answers the same rows; the LAND source names those tokens on the registry's
own rows, so its per-token lookups run for the listed parcels only. The
capped total reads the order legs only when a filter needs them: they are
left joins of at most one row, so a sort on them changes no count.

A sort by price or listing time (`cheapest`, `recently_listed`) puts the
rows with no order last, by contract and token. Without an owner and
without a filter that keeps only listed rows, the page reads each source as
two parts: its rows with an order, drawn from `on_sale` under the sort, and
its rows without one, read in the source's key order (`shop.nft`'s and
`land_authz.token_right`'s primary keys), each part giving its first `first
+ skip` rows. The two parts hold every candidate of the source, so their
union holds the window of the whole set, and no read prices every
candidate. With `isOnSale=false` only the second part is read. An owner's
page keeps one part unless the owner holds more than 1,000 tokens
(`LARGE_OWNER_TOKENS`, counted in the read's snapshot): a typical owner's
price-sorted page takes 10 ms that way and 240 ms split (the cost of
reading every listed token first), a 32,000-token owner's 7 to 8 s and
0.6 s.

Each candidate row's v3 listing is a lateral lookup in `unified_trades`,
which these statements declare `NOT MATERIALIZED`: the lookup reads the
listings of that token through `trade_assets_erc721_token_idx` on
`shop.trade_assets_erc721 (token_id)` and the trades its owner signed
(`idx_trades_signer_created`), instead of scanning every open listing for
every row. The index is 432 kB on 4,900 listing assets (the table 528 kB);
each ERC-721 asset that the trades mirror or a local signed trade inserts
adds one entry, and the migrate object pass builds it. Planning such a
statement takes about 9 ms. The lateral orders by `shop.trades.created_at`,
a `timestamp(3)`, so the tie-break matches the wire's millisecond value
without applying an epoch expression to the indexed sort column. A
32,000-token owner's listed page took 211–221 ms on the
[focused fixture](METRICS.md#nft-listing-publication-and-page-reads).

Measured on a second seeded database (2,999,100 Polygon tokens over 100,000
items of 5,000 collections, item popularity cubic-skewed so one collection
holds 175,000 tokens and the smallest about 200; 200,000 Ethereum v1 tokens
and 300,000 names; 20 owners of about 32,000 tokens among 300,000; 64 tokens
share each mint time; 90,000 parcels and 2,000 estates; 4,450 open legacy
orders and 4,600 served v3 token listings, some signed by an address that
no longer holds the token; PostgreSQL 18, warm cache, `first=24`, each
statement run through the route's query builder with bound parameters).
Its rows were inserted in mint order, so the heap follows
`nft_mint_order_idx` (43 MB here, 105 MB on the earlier seed) and the deep
windows below are a lower bound for a table folded in another order.

| Page without an owner | Page | Capped total | Where the time goes |
|---|---|---|---|
| newest, `category=wearable` | 30 ms | 92 ms | the Ethereum source passes the 238,000 names minted after the newest v1 token (22 ms) |
| newest, no category | 291 ms | 88 ms | the LAND source reads every parcel's mint before sorting |
| newest, `category=wearable&isOnSale=true` | 767 ms | 785 ms | 8,200 listed tokens, each with its token, item, order and listing lookups |
| newest, `isOnSale=true`, no category | 838 ms | 822 ms | the same, with names and LAND |
| cheapest or recently listed, `category=wearable&isOnSale=true` | 745 to 770 ms | 730 ms | the same |
| newest, `category=wearable&isOnSale=false` | 1.0 s | 0.5 s | the listing lookup of each row walked |
| newest, `category=wearable`, `skip=1,000` | 269 ms | 78 ms | 1,024 rows of each source |
| the same, `skip=10,000` | 916 ms | 76 ms | 10,024 rows of each source |
| the same, `skip=99,976` (the 100,000 window) | 2.6 s | 71 ms | 100,000 rows of the Polygon source with their lookups, the Ethereum source sorted on disk |
| newest, no category, `skip=10,000` | 1.6 s | 91 ms | four sources of 10,024 rows |
| the same, `skip=99,976` | 3.9 s | 95 ms | 392,000 rows sorted on disk (130 MB) |
| newest, one creator of 3 items | 75 ms | 73 ms | drives from `items_creator_idx`; the Ethereum source reads its 200,000 tokens |
| newest, `itemRarity=unique` (40 tokens) | 107 ms | 112 ms | drives from the items of that rarity through `nft_item_idx` |
| newest, `itemRarity=mythic` (85,000 tokens) | 204 ms | 222 ms | walks `nft_mint_order_idx` |
| name, `category=wearable` | 380 ms | 78 ms | the items sorted by name, then `nft_item_idx` |
| name, no category | 0.7 to 1.2 s | 96 ms | the same, and 300,000 names sorted |
| recently sold, `category=wearable` | 28 to 31 ms | 80 ms | walks the latest sales and the legacy orders newest first ([Recently sold](METRICS.md#recently-sold), measured with `shop.nft_last_sale` on a later seed, where sorting every held token takes 1.9 s) |
| recently sold, no category | 123 to 142 ms | 94 ms | the same, over four sources (2.4 s sorted whole) |
| cheapest or recently listed, `category=wearable` | 736 to 740 ms | 65 ms | the listed part (8,200 listed tokens with their lookups); the unlisted part reads 24 rows |
| the same, no category | 791 ms | 82 ms | the same, with names and LAND |
| the same, `category=wearable`, `skip=1,000` | 749 to 755 ms | 65 ms | 1,024 unlisted rows of each source added |
| the same, no category, `skip=1,000` | 918 to 985 ms | 83 ms | the same over four sources |
| the same, `category=wearable`, `skip=99,976` | 2.4 to 2.5 s | 67 to 75 ms | 100,000 unlisted rows of each source with their lookups |
| the same, no category, `skip=99,976` | 8.1 s | 83 ms | the LAND source's 91,600 unlisted rows with their per-token lookups (4.4 s), 400,000 rows sorted on disk |
| cheapest or recently listed, `category=wearable&isOnSale=false` | 19 to 21 ms | 458 to 509 ms | 24 rows in key order |

A page sorted by price or listing time that read every candidate before
the sort ran past the pool's statement timeout (`PoolSettings`, 60 s by
default) on this seed. With `unified_trades` materialized, no token index
and the LAND source unrestricted, the same seed took 2.9 s for the
wearables on sale (page and total), 30 s for the on-sale page naming no
category, 59 s for `isOnSale=false`, and 30 s for the capped total of a
sort by price. Every statement of these reads (`/v1/nfts`, the nft leg of
`/v1/prices`, the estate sizes) runs under a transaction-local
`statement_timeout` of 10 s (`READ_STATEMENT_TIMEOUT`), above the slowest
ones measured here (8.1 s), and a cancelled one answers 503 naming the
bound. The bound is per statement: a page runs at most four heavy ones
(the owner's count, the page, the capped total, the estates' parcels), so
it holds its connection up to 40 s rather than the pool's 60 s for each.
Planning a split page takes 15 to 23 ms.

With an owner: a 32,000-token owner's `category=wearable` page 78 ms and
total 167 ms, its `isOnSale=true` page 277 ms, and its page sorted by price
7 to 8 s read in one part, the listing lookup of each of its tokens (0.6 s
in two parts, as such an owner's page is now read), and its capped total
with no category 7 to 8 s. A statement
repeated on one connection is planned generically from its sixth run: that
plan took 1.0 s for the 78 ms page and 1.3 to 1.6 s for the price-sorted one.

The earlier seed (3.0M Polygon tokens, 3,500 legacy orders, no v3 listing)
gave, before and after the per-source windows: newest wearables 1,605 ms to
15 ms, newest with no category 5,138 ms to 282 ms. `sold_at` of the LAND
source is a scalar subquery the plan evaluates for the page's rows only.
`the_per_source_window_pages_like_the_whole_set` compares the page with the
whole set sorted and paged over every sort, filters and pages inside and
past a source's rows, with legacy orders, v3 listings and a listed parcel,
and checks the totals. The index on `(network, minted_at DESC,
contract_address, token_id)` answered within 6 ms of `nft_mint_order_idx` at
396 MB against 105 MB. Unmeasured: production data, a cold cache, and
concurrent reads.

`catalyst schema migrate`'s object pass builds `nft_mint_order_idx` on
`shop.nft` (no step under `schemas/migrations/`) in the migrate transaction,
not concurrently, so writes to that table wait for the build: about 2 s on
the 3.5M seeded rows, unmeasured on production. Writers are stopped for a
release anyway. To build it outside that window, run beforehand, with the
same definition as `schemas/30_shop.sql`:

```sql
CREATE INDEX CONCURRENTLY nft_mint_order_idx
    ON shop.nft (network, minted_at DESC) WHERE owner IS NOT NULL;
```

The object pass creates only objects the database lacks, so it then skips the
index. A failed concurrent build leaves an invalid index of that name: drop it
before retrying. Each nft fold maintains the index beside `nft_owner_idx` and
`nft_item_idx`.

The recently sold walk's indexes come the same way: the object pass builds
them in the migrate transaction, which blocks writes to `shop.nft` and
`shop.nft_last_sale` while they build. They took 1.4 s and 1.2 s on the
3.5M-token seed in [Recently sold](METRICS.md#recently-sold); production's
build time is unmeasured. Whenever production's `shop.nft` is larger than
that seed, build them before the release with the same definitions as
`schemas/30_shop.sql`:

```sql
CREATE INDEX CONCURRENTLY nft_last_sale_recent_idx
    ON shop.nft_last_sale (network, sold_at DESC, contract_address, token_id);
CREATE INDEX CONCURRENTLY nft_sold_order_idx
    ON shop.nft (network, sold_at DESC, contract_address, token_id)
    WHERE sold_at IS NOT NULL AND owner IS NOT NULL;
```

The sales fold maintains the first beside `nft_last_sale_block`; the nft
fold maintains the second, which holds only the held tokens with a legacy
`OrderSuccessful`.

The DCL NAME owner read (`services/catalyst/shop/src/market/names.rs`) looks
a label up lowercased, through `nft_ens_label_idx`, which only the
DCLRegistrar's rows enter (`ens_subdomain` set). The object pass builds it the
same way; to build it outside the release window:

```sql
CREATE INDEX CONCURRENTLY nft_ens_label_idx
    ON shop.nft (lower(ens_subdomain)) WHERE ens_subdomain IS NOT NULL;
```

Its size and the lookup time on production data are unmeasured.

## Legacy bids

On a node that walks the nft and sales indexes, `/v1/bids` and the activity
feed's bids legs read the legacy bids of both networks (ERC721BidV2 on
Polygon, ERC721Bid on Ethereum) from `shop.nft_bid`, the sales folds' table,
in `services/catalyst/shop/src/market/bids.rs`. No legacy bid read asks the
subgraph there.

Each read runs on one `REPEATABLE READ, READ ONLY` snapshot, at one instant
taken once the snapshot is established: the trades mirror's bids are read on
it too. The native Ethereum book checks the ready land-authz publication
for its served registries on that snapshot. An unavailable LAND fold
returns the `land-authz-index` envelope. Each statement is bounded by the
`/v1/nfts` statement timeout.
For each network read, the snapshot checks:

- the trades mirror and its trade-events verdicts are ready (otherwise their
  envelopes);

- the network's `sales` cursor is published: its whole history, a fold
  within 30 minutes, bound to the chain the node serves there
  (`Settings::catalogue`), out of quarantine. Otherwise the read answers
  the `sales-index` envelope. `folded_block` is not compared with
  `last_block`, as for the nft index's readers: a pass advances the latter
  before it folds;
- the network's bid book holds that published fold. The shared
  `shop.projection_write` triggers mark changed bid rows pending in the
  writer's transaction and acknowledge them when the sales cursor publishes.
  This includes legacy writers, the Ethereum bid history repair and writes at
  an unchanged height. A walk advance without book writes keeps serving. A
  pending write answers the `sales-index` envelope until publication and
  increments `catalyst_shop_bid_book_unpublished_fold_reads_total` for the
  network;
- on Ethereum mainnet, the `ethereum_bid_history` repair complete and
  explaining the cursor (otherwise the `sales-index` envelope);
- the nft index is fresh on the network, on that same chain (otherwise the
  `nft-index` envelope);
- the catalogue supplying the network's collection membership has
  published. The reader uses the native collections fold while it owns the
  network and waits for a complete collections mirror pass after hand-back,
  even while the mirror's copy is empty;
- every bid in the request's scope (its filters but the seller's) has a
  seller.

The scope, the page and the total hold only bids on the catalogue the nft
index walks on the served chain: a `shop.collections` row of that
`chain_id`, `testnet_verified` on a testnet, and on Ethereum that chain's
LAND, Estate and names registrar. The bid contracts take any ERC721, and the
subgraphs kept no bid on an asset they had not catalogued; the walks never
read such a token's transfers. Each network's total is capped at the
reader's cap, and the networks are summed.

A bid's seller is the one the fold stored, unless an nft rewind the fold
has not rechecked yet (`shop.bid_seller_recheck`) lies before the bid and
no acceptance named it. Otherwise it is the token's latest transfer before
the bid in `shop.nft_event`, when the nft walk's log reaches the bid's block
and no backfill of the contract below its walk is owed
(`shop.nft_contract`, the fold's own rule): a transfer the backfill has yet
to add may be the latest.
On Ethereum, a seller inferred from the NFT log needs a matching NFT and
sales block hash at or after bid creation. The read compares each walk's
tip and its retained checkpoints. The same proof covers both a seller
stored by the sales fold and one looked up from a transfer on the read.
An acceptance names its seller directly. A missing shared block returns
`nft-index` before seller filtering or pagination.
A LAND or estate bid's is the token's latest transfer before the bid in
`land_authz.authz_event`, when the land index's published block reaches the
bid's block (the nft walk does not read their transfers) and the land log is
proven on the sales walk's branch through it: the highest block at which
the land cursor's block or checkpoint hash equals the sales cursor's or one
of its `shop.chain_checkpoint` hashes (two point lookups on their primary
keys). The two walks trail the head by their confirmations only, so after a
fork they can publish the same height on different branches.
A bid with neither fails the read closed with the envelope of the index it
waits on (`nft-index` or `land-authz-index`), rather than being served
without its seller or left out of a `seller` filter. That happens while the
sales walk is ahead of the other walk.

An Ethereum bid carries its creation's fingerprint as 0x-prefixed hex (`0x`
when empty or not kept) and the chain's ERC721Bid as `bidAddress`; a Polygon
bid an empty fingerprint, as the collections subgraph had none.

Statuses are the subgraph's: an acceptance reads `sold`, and a bid the
contract dropped when another bid on its token was accepted reads
`cancelled`.

A mirror (v3) bid on an item names the item's creator as its seller only
from an item row of the trade's chain, verified there on a testnet. On a
node that does not walk the indexes, the trades readiness and the mirror's
bids are one short read-only snapshot, released before the subgraph is
awaited, whose instant the subgraph's filter takes. On an NFT walker, a
mirrored ERC721 bid that reads `shop.nft` requires a fresh NFT ownership
publication for the served chain. On any node, mirrored LAND and Estate bids
get their sellers from `land_authz.token_right` and require a ready LAND fold
for the served chain's registries. The scoped mirror bids determine which
ownership publications the read needs to check.
NFT-index 503s are counted by network in `catalyst_shop_bid_nft_unavailable_reads_total`.
The check runs before any seller filter or pagination, so a pending owner
change cannot move bids between seller pages or totals.

The collections subgraph leg compares raw expiry in two disjoint ranges.
Second values use the request cutoff in whole seconds. Millisecond values
use the same cutoff in milliseconds. The Graph applies this filter to
both the page and the count.

Measured on 60,000 synthetic bids over 2,000 catalogued contracts, plus
3,000 bids on 200 contracts outside the catalogue, with 2M transfers and
6,000 bids without a stored seller (PostgreSQL 17, warm cache), no index
added. The catalogue check is a join in a page and a total, and one primary
key probe per bid in the unresolved-seller check, where a join misjudged the
few bids it reads and compared each with the whole catalogue (180 ms):

| Read (first = 100) | Time |
|---|---|
| the unresolved-seller check (`nft_bid_seller_unknown_idx`) | 22 to 27 ms |
| no filter, newest first / its capped total | 20 ms / 2 ms |
| one bidder (the activity leg) | 5.6 ms |
| one seller (the activity leg), page and total | 48 ms and 46 ms |
| one token | 0.5 ms |
| open, most expensive | 17 ms |

These timings cover a book with no pending seller recheck. A pending recheck
also inspects bids created past its start, whose stored sellers may have
changed. That case can scan a larger part of the book and is unmeasured.
The native Polygon bid reads are uncached. `shop.nft_bid` has no dedicated
index for bidder, seller, expiry, creation time or price filters. Watch the
seller-filtered page and count as the book grows. At 60,000 synthetic bids
they took 48 ms and 46 ms respectively.

## Legacy Marketplace orders

`shop.legacy_order` is the legacy on-chain order book of `/v1/orders`,
`/v1/orders/open-by-items` (and credits pricing through it), the activity
feed's orders leg and the legacy listings of both catalog versions on a
node that walks the NFT index. It is one row per
`OrderCreated` of the Marketplace contracts the nft walk takes in, folded
from `shop.nft_event` by `services/catalyst/shop/src/market/legacy_orders.rs`.
Incremental writes are part of the NFT fold. A full rebuild writes a private
book first and publishes its differences under the NFT cursor lock. Shop
owns this projection.

Invariants:

- The row of an order is a deterministic function of its token's order logs:
  the latest creation of the id, sold or cancelled by the event naming the
  id, otherwise cancelled by the token's next creation on either
  Marketplace of the network, otherwise open. `expires_at` is milliseconds,
  the log's normalised value.
- A fold rewrites every order of each token an order event past its marker
  touched, over the token's whole history, and leaves an unchanged row
  alone. A rebuild (`since = -1`) opens the private build.
- A reorg rewind deletes the orders of the tokens whose events it deletes,
  in its own transaction, and clears the publish marker; the rebuild that
  follows restores the orders whose creation remains.
- `transferred` is not stored: a reader derives it on its snapshot from the
  token's owner (`shop.nft`, or `land_authz.token_right` for LAND and
  estates). An open order reads `open` while the published fold proves its
  seller holds it. An owner row or a raw transfer beyond the fold withholds
  that proof, as does an unfinished NFT contract backfill or refold. A
  testnet collection also needs an active watch and a verified collection
  row on the served chain. The Ethereum NAME registrar uses its fixed
  deployment. An unproven open order reads `transferred` before the status
  filter, total and page. The reader serves only
  the orders of the catalogue the nft index walks on the served chain (a
  `shop.collections` row of that `chain_id`, `testnet_verified` on a
  testnet) and of that chain's LAND and Estate registries and DCLRegistrar,
  in the page, the item filter and the total. Its rows carry the served
  chain as `chainId`.
- The book's marker per network (`shop.legacy_order_cursor`) is the nft
  walk's last block when the order fold last ran and that block's hash. The
  fold refolds the orders touched past the lower of the block and the nft
  fold's `since`, so the book catches up with nft folds a replica on an
  earlier binary ran during a rollout without writing it.
- The sale-history repair rewrites `order_successful` rows at or below that
  block: it fills a missing buyer, seller or block time, and inserts a sale
  the walk missed. A row trigger on `shop.nft_event`, firing only for order
  events, queues the token of any order event written at or below the
  book's block in `shop.legacy_order_refold` (network, contract, token;
  primary key only), whichever binary wrote it, an earlier one's included.
  The next order fold refolds those tokens with the ones touched past its
  marker and deletes them in its own transaction. The queue holds a repair
  window's tokens until the next fold or the shadow rebuild drains it.
  The trigger costs one primary-key read of `shop.legacy_order_cursor` per
  order event written; transfers do not fire it. While a network has a
  refold queued, its book is not read. The `nft-index` message names the
  queued refold separately from a book behind its published fold, and
  `catalyst_shop_order_book_readiness_refusals_total` counts them by
  network, route and reason (`refold_queued` or `fold_behind`). The reader
  reports a queued refold once the book reaches the published fold.
  An earlier binary can republish that network
  without draining the queue. Refusals can continue until a writer with
  the order fold takes the walk and publishes. Another network's queue
  does not withhold this one. Operators can inspect the queue with no read
  traffic using `SELECT network, count(*) FROM shop.legacy_order_refold
  GROUP BY network`.
- The book stands only while the nft walk's recovery point at its block
  (`shop.chain_checkpoint`) carries its hash. Every binary's rewind drops the
  points past its target, so a branch republished at the same height carries
  another hash; a book left behind past the 64 kept points loses its point.
  The NFT fold opens a private build for an unstanding book or a full NFT
  fold. A rewind lowers the live marker and clears its hash. The build
  verifies the opening checkpoint and moving anchor and uses the cursor's
  rewind and rebuild counters to distinguish ordinary pruning from a
  branch change.
- A reader serves the book only while it stands and its marker is the
  published NFT fold (`folded_block`) on the read's snapshot. An active
  private build returns the `nft-index` envelope until it publishes,
  including a `since = -1` rebuild over a previously served book. The
  walk publishes a fold only after it commits and reads the head, so between
  the two the rows hold an unpublished fold: a read then answers the
  envelope rather than rows past the published block. A walk that advanced
  without folding leaves the book at the published block, still read.
- The full fold probes at most 513 raw events in primary-key order. With
  at most 512 events, no order events, and no live rows or queued refolds,
  it can publish an empty book immediately. Otherwise it opens
  `shop.legacy_order_rebuild` with the NFT checkpoint at `upto`. It neither
  clears the live book nor deletes queued repairs when opening. The NFT
  walk publishes as usual and runs alone while the build or its cleanup
  needs the lane.
- Each step processes at most 4,096 rows or order keys. The initial scan
  and tail seek by `(block_number, log_index)` on the source primary key.
  Only order logs enter the indexed build input. One creation page uses
  indexed next-creation and latest-terminal probes to materialize the
  private book. Repairs behind the scanned position enter a revisioned
  queue that a deployed writer cannot consume. Replay pages the input and
  output for a token and repeats if its revision changed.
- The lane sets its deadlines before locking the NFT cursor. The pass
  allows two minutes, each transaction gets up to 15 seconds, and lock
  waits get at most 10 seconds. The rows and their positions commit
  together, so the next pass resumes after a timeout or crash. A step
  that runs out of its full budget after acquiring the cursor halves the
  page size for the current writer acquisition.
- After the private book catches up, the lane marks only that network's
  legacy order projection pending. Bounded pages of the live and shadow
  primary keys discover deletions, insertions and changed rows. A separate
  queue records live writes from a deployed writer during reconciliation
  and shadow writes during catch-up after the keyset pass. The live
  relation and its indexes stay in place.
- Same-height NFT publications still acknowledge NFT ownership and
  `nft_order`. The schema keeps `legacy_order` pending through
  reconciliation and any branch restart. Under the NFT cursor lock, the
  final step checks that the tail and the queues are caught up, then
  records the certified book marker. The next ordinary NFT publication
  acknowledges the complete book. A newer complete publication by a
  deployed writer can retire the private build before it starts to write
  live rows. Private cleanup runs in bounded steps. The schema object
  pass creates the new objects without reading the log.
- Order-event insert, update and delete triggers look up the shadow
  scan position once per order event and queue covered tokens. Live
  and shadow order statement triggers journal affected keys during
  reconciliation. The legacy pending trigger checks the network's
  rebuild row when an NFT publication tries to acknowledge it.
  The lane reports a stalled rebuild after 30 minutes without progress.

While the legacy book is unavailable, routes that require it report
`503` with source `nft-index`. Unfiltered catalogue browsing can omit
legacy listings. NFT ownership, `/v1/nfts`, direct v3 trade reads and
reads scoped to the other network can continue publishing and serving.
The rebuild row's `phase` and `progressed_at` show whether it is
advancing, and the network's `legacy_order` row in
`shop.projection_write` shows whether its completed book has been
acknowledged.

For the earlier full-replacement baseline on local PostgreSQL 17.6 with
1M synthetic Matic shadow rows, 1,000
Ethereum rows and the existing live indexes and projection write triggers,
the cursor-locked publication transaction took **39.05 s** on an empty
Matic book and **56.11 s** when replacing 1M visible Matic rows. The
replacement insert took 53.56 s. Each transaction preserved the Ethereum
rows and published exactly 1M Matic rows. This is one local measurement
per case, without concurrent writer load.
The earlier single-transaction differential publish took **40.71 s** on an empty Matic book and
**4.79 s** on a successor with 10,000 changed rows, including 1,000
replaced keys, with the same row counts. Both runs preserved the 1,000
Ethereum rows. These are single local measurements without a competing
writer. On the current lane, a local full rebuild of one million Polygon
orders alongside 142,000 Ethereum rows reached the next acknowledgement
in **120.03 s**. The shared legacy projection gate was pending for
**52.40 s**. [Measured rebuild workload](METRICS.md#marketplace-legacy-book-publication)

The page, count and readiness checks share a `REPEATABLE READ, READ ONLY`
snapshot. An explicit network or chain-bound contract can narrow the NFT
publish checks. A shared address reads both eligible networks. A live mainnet v3
listing keeps its network in scope through an ownership rewind, and an
unknown address keeps both networks in scope. LAND and estate ownership checks use
the same snapshot. Open v3 listings check the trades mirror and the verdicts
of the networks read. Legacy-only status and buyer filters skip those
checks. Each statement uses the `/v1/nfts` statement timeout. Cancellation of
a trades mirror or trade-events marker read returns the standard statement
timeout response for orders and bids. An unreadable trade-events marker
otherwise returns the named `trade-events-index` response.

- the page: the filters, a sort (`created_at`, `updated_at`, `price` or
  `token_id`, ties by id) and `LIMIT first + skip`, beside the v3 listings
  of the same snapshot;
- the total: each network's count capped at 5,000, or at the deep window
  for a deeper page, summed, as the subgraph reader counted;
- open-by-items queries the requested contracts together on that snapshot.
  A lateral legacy query takes each contract's cheapest window using
  `legacy_order_open_idx` on contract address and price. The v3 query ranks each contract's newest 1,000 backed
  listings. The merge compares their full integer prices and applies the
  item filter after the `perContract` cut. The local statement shares a
  10-second bound across all requested contracts. Graph-backed legacy orders keep their page limit
  and use one batched query for the local v3 leg.

Writers that predate the book's marker (an earlier binary's nft fold during
a rollout) write `shop.nft` all the same. So readiness also reads
`shop.projection_write` (below, "Fold-written projections and their
publication"): a write to `shop.nft` or `shop.legacy_order` that no
publication has acknowledged refuses the read, whichever binary wrote it and
at whatever height. Reads refused that way are counted by
`catalyst_shop_order_book_unpublished_fold_reads_total` during the window
between a fold's commit and its publication. The denominator is
`catalyst_shop_order_book_fold_read_checks_total`, incremented once for each
attempted network's publication check. Both counters use `network` and
`route` labels. The route is `orders`, `open_by_items`, `activity`, `catalog`,
`nfts` or `owners` (`/v1/owners`, which checks the NFT fold alone). Each activity page takes its own book snapshot and counts its checks.
For the catalog label this also counts a withheld book leg on an
ordinary page that can still serve item metadata.

### Fold-written projections and their publication

`shop.projection_write` holds, per cursor (`indexer`, `network`) and
projection table, whether the projection holds a write no publication has
acknowledged (`pending`), and the cursor's last block at the latest write.
Statement-level triggers with transition tables on `shop.nft` and
`shop.nft_order` and `shop.legacy_order` (the `nft` cursor) and `shop.nft_bid` (the `sales`
cursor) set `pending` for the networks a statement wrote; a no-op upsert or
an empty statement sets nothing. A trigger on `shop.chain_cursor` clears it
when a publication commits (`folded_block` and `folded_at` set by any
binary's `mark_folded`, at the same height too). The table is created by the
object pass. Initially existing cursors seed their ownership, legacy book and
bid projections pending until the next publication. The `nft_order` proof
starts at the first NFT publication after the object pass adds its triggers.
Its cursor trigger also handles an empty projection and a publication from
an older writer after upgrade. Each cursor and projection use one row. A
write statement builds a transition table sized by the rows it changed.
A reader checks the writes on the response snapshot. An order-dependent
NFT page requires an explicit acknowledged `nft_order` row and checks the
ownership projection for the collections or NAMEs it reads.

The NFT fold commits before the head RPCs and a separate publication
transaction. A read that sees one of its required projections pending
returns `503 nft-index` until the publication acknowledges those rows. A
failed head RPC can extend this gap to the next successful publication.
In a local PostgreSQL test with two simulated Polygon RPCs at 25, 100 or
250 ms each, the p95 gap was 57, 207 or 508 ms. With a row-changing fold
every five seconds and uniform arrivals, those windows cover about
1.1%, 4.1% or 10.2% of single-network checks. The `nfts` counters above
measure the rate by network. See the [NFT listing measurements](METRICS.md#nft-listing-publication-and-page-reads).

The NFT and sales folds, rewinds and rebuild clears lock the chain cursor
before writing these projections. Rewind and clear take any notification
cursor locks first. Publication takes the chain cursor before acknowledging
pending writes. RPC reads run outside these transactions. In a mixed-version
rollout, an older writer can still take a projection-write lock before the
chain cursor and deadlock with a publisher. Drain the old walker before
letting the replacement own the same cursor to avoid that overlap.

Indexes: `legacy_order_token_idx` (`(contract_address, token_id)`: the
fold's and the rewind's per-token rewrite, and a token filter, which names
no network), `legacy_order_seller_idx` (an owner's orders newest first),
`legacy_order_buyer_idx` (the orders a buyer filled),
`legacy_order_created_idx` and `legacy_order_updated_idx` (the newest-first
and recently-updated windows with no filter), `legacy_order_open_idx` (a
contract's open orders by price) and `legacy_order_open_price_idx` (every
open order by price). `legacy_order_open_expiry_idx` reads the next open
order expiry on each network for the v1 catalog memo.
`legacy_order_issued_idx` supports unscoped token
ID sorts in either direction, with an incremental sort for order ID ties.
`legacy_order_price_idx` sorts unscoped orders by price and order ID
when the caller asks for every status. See the
[order-book read measurements](METRICS.md#marketplace-order-book-reads).

The object pass builds missing indexes in its migration transaction and
blocks writes to the book until that transaction commits. On a large live
book, an operator can build these indexes before the migration, outside a
transaction:

```sql
CREATE INDEX CONCURRENTLY IF NOT EXISTS legacy_order_issued_idx
  ON shop.legacy_order (token_id);
CREATE INDEX CONCURRENTLY IF NOT EXISTS legacy_order_price_idx
  ON shop.legacy_order (price, order_id);
CREATE INDEX CONCURRENTLY IF NOT EXISTS legacy_order_open_expiry_idx
  ON shop.legacy_order (network, expires_at) WHERE status = 'open';
```

Schema status checks index names. Before migrating, verify that these indexes
have `pg_index.indisvalid` set and that `pg_get_indexdef(indexrelid)` matches
the canonical definitions. Drop and rebuild any invalid or mismatched index
before relying on its name.

The fold finds the event that ends each order with one backward probe of
`nft_event_token_idx` per order (`LATERAL ... LIMIT 1`). As a join of the
created orders with the ending events, the planner estimated both at one
row and rescanned every order per order: an Ethereum rebuild of 300,000
orders did not finish in ten minutes.

Measured on a synthetic upper bound (PostgreSQL 17, warm cache): 5M
Polygon transfers, 700,000 Polygon orders over 400,000 tokens of 2,000
collections and 300,000 Ethereum orders over LAND, estates and names, a
quarter sold and 30% cancelled by id, 130,050 left open:

| Operation | Time |
|---|---|
| the first fold after an upgrade, from an empty table (1M orders from 6.6M log rows) | 20.4 s, plus 2.8 s for the seven indexes when it was the schema run's seed |
| a rebuild over a filled table (no row changes): Polygon / Ethereum | 11.1 s / 7.7 s |
| a rebuild of Polygon from an empty table (after a rewind) | 25.5 s |
| a steady pass (the last 1,000 Polygon blocks, nested loops) | 6.6 ms |
| a catch-up pass (the last 200,000 Polygon blocks) | 0.87 s |

The heap and indexes in that fold benchmark totalled 719 MB (346 MB heap,
the primary key 145 MB, `legacy_order_token_idx` 98 MB,
`legacy_order_seller_idx` 74 MB, the rest under 25 MB each). The unscoped
sort indexes add 130 MiB in the
[order-book read fixture](METRICS.md#marketplace-order-book-reads).

| Read (first = 100 unless noted) | Page | Capped total |
|---|---|---|
| no filter, newest first | 1.1 ms | 2.4 ms |
| one owner (the activity leg) | 2.5 ms | 0.5 ms |
| one buyer | 1.6 ms | |
| one token (a LAND parcel) | 0.3 ms | |
| a collection's open orders, cheapest (and open-by-items, 500) | 0.3 ms | |
| every open order, cheapest | 65 ms | 0.86 s |
| `status=sold`, recently updated | 1.6 ms | |
| the deepest window (25,000), newest first | 128 ms | 7.4 ms |

The capped total of every open order reads each open order's owner until it
counts 5,000 open ones; in the synthetic data 98% of the open orders' tokens
had moved or had no owner row, so it read all 130,050. Production row counts are
unmeasured.

## Internal signed request replay workload

The gatekeeper consumes nonces after verifying the dedicated HMAC signature for
Pulse joins, renewals and releases, or message-router startup and reconnect
requests. Pulse renews each peer/room lease at half its two-second TTL, with 128
authority jobs. The 16,384-lease bound permits that many renewals per second as
offered load before churn; it does not establish supported throughput. The
existing serve pool defaults to 60 connections shared with other work.

Comms owns `social.internal_request_authority` (`scope`, `clock_second`,
`nonce_count`), `social.internal_request_nonce` (`scope`, `nonce`,
`expires_second`) and `social.internal_request_shard` (`scope`, `shard`,
`clock_second`, `nonce_count`). The old authority rows retain the nonce foreign
key and the clock floor used at cutover; their counters are not maintained by
new admission. A previously unused domain creates its parent row on first use.
Ordinary requests do not update or take an exclusive/update lock on a
domain-wide authority row; nonce foreign-key checks can take compatible key-share
locks. No importer reads or writes these operational relations.

Pulse uses 256 partitions with quota 1,024 each; the router uses 16 with quota 64.
The totals remain 262,144 and 1,024 per database, shared across all replicas,
audiences, identities and key rotations. The first SHA-256 byte of the canonical
16-byte nonce, modulo the domain's partition count, selects the partition in
SQL. Both clients generate random nonce bytes. The mapping is fixed across
processes and restarts; a full partition refuses a new request even if other
partitions have space. These are exact logical retention caps, not memory,
disk-size or throughput guarantees.

The original `(scope, nonce)` primary key remains the exclusion boundary.
Each partition tracks its exact retained count and effective clock floor.
The function can refuse a known nonce or an out-of-window timestamp without
a row lock, cleanup or accounting update. A potentially admissible request locks
its partition, reads the greater of its floor and the current database second,
and rechecks freshness and duplication. Freshness is inclusive at ±5 seconds
for Pulse and ±30 for the router. Rows expire 11/61 seconds after acceptance,
covering the complete window for future-dated requests.

Cleanup selects at most 1,024 expired entries from the selected partition's
expression index `(scope, derived shard, expires_second)` and deletes their
`ctid` values within the same statement. Function-local planner settings prevent
sequential/bitmap scans from turning the bounded selection into a whole-table
scan or sort, including before statistics exist. Expired unswept entries still
count and conservatively exclude reuse. Deletion, insertion, exact accounting
and every clock advance needed for them commit together. Stale/seen refusals do
not repeatedly rewrite hot rows. Accepted traffic still creates tuple versions;
long snapshots, vacuum lag, index size and WAL require operational observation.

The helper sends `SET LOCAL` deadlines and the function in one implicit SQL
transaction through the existing pool. Only fixed scope text, hex-encoded nonce
bytes and a parsed integer enter the SQL. Its total deadline is 500 ms; server
lock and statement limits are 400 ms. `RawSql::fetch_all` drains the final
`ReadyForQuery` after commit. A result row alone never authorizes work. Errors,
timeouts and uncertain commits refuse; a downstream failure consumes the nonce,
so a retry needs newly signed bytes. Cancellation must release or discard the
connection without leaving a transaction or settings behind.

Pulse retains a 650 ms aggregate server budget and a 750 ms caller timeout;
separate full deadlines for each phase would violate that caller limit. Router
handlers have 16 nonwaiting permits per serve and a 500 ms body-read deadline;
exhaustion returns 503 and body timeout returns 408. After HMAC verification,
application-clock filters reject timestamps more than 65/90 seconds away before
SQL. They only refuse and do not replace SQL's narrower acceptance window.
An application clock fault can refuse valid requests. For Pulse, a well-formed
bad signature is unauthorized even when stale, while malformed headers and a
verified stale timestamp are invalid; these distinctions both use HTTP 401.

The opt-in signed-handler workload uses loopback HTTP with the actual 750 ms
request deadline, a bounded initial population, at most 128 concurrent authority
jobs, the shared pool, unrelated reads, churn, synchronized/staggered renewal,
and optional expired backlog or database delay. Compare the previous serialized
SQL body and partitioned SQL with the same workload; report local RTT, latency,
failures and retained members at increasing rates, including the first failing
envelope. An always-allow room policy remains an optimistic fixture, not an
actual Pulse/LiveKit or production-capacity proof. Full-capacity and production
operation require measurements at the intended placement over multiple retention
windows; configured maxima and successful small fixtures are not that evidence.

Fresh bootstrap and the missing-object pass install the new partition relation,
its seed, the expression index and hash-named function from `schemas/40_social.sql`.
A conditional pre-initialization block locks the old authority and nonce tables
against writers. The seed initializes all 272 partitions atomically from actual
retained rows and inherited domain floors, including empty partitions. It checks
old count agreement and each quota. An overfull partition aborts the entire
transaction; no live facts, expiry or floor are rewritten. Repeated migration
leaves initialized partitions alone. Existing schema receipts remain unchanged.

Close both routes and their callers on every old replica, drain in-flight work,
and wait at least 61 seconds after the last old admission before reopening only
new replicas. Migration must complete first; mixed old/new writers are unsupported.
If an overfull legacy partition prevents initialization, waiting alone does not
remove its expired rows. Use this bounded maintenance procedure only before the
partition relation has been successfully initialized:

1. Keep both routes and callers closed and verify all old transactions are drained.
   Verify synchronized database time, old count/row agreement, absence of
   `social.internal_request_shard`, and that the installed old release supplies
   `social.admit_internal_request_0465f07f42ed` with its reviewed cleanup behavior.
2. In an explicit transaction with finite lock/statement limits, call that function
   for the affected fixed scope with a 16-byte zero nonce and timestamp `0`.
   Require result `1` (stale) before committing; otherwise roll back and stop.
   The old function performs its bounded expiry cleanup before refusing that
   timestamp, inserts no nonce, and maintains its count and monotonic clock floor.
3. Repeat only while safely expired backlog remains, then retry migration. Never
   call the old function after partition initialization: it would bypass the
   partition counters. Do not manually delete nonce rows or lower clock floors.

A future floor can leave protected rows beyond the ordinary 61-second wait.
Keep admission closed as needed and wait for synchronized time to reach stored
expiry values before cleanup. A clock reset or floor decrease could make an old
future-dated signature valid again later. Recovery therefore retains floors;
a faster key/epoch cutover needs separate review. Database restore that may lose
committed admissions requires both routes and callers closed, drained old writers,
a synchronized clock and at least 61 seconds after the last old admission before
reopening. Retained future floors and expiry boundaries still apply.
See the [replay authority decision](docs/adr/2026-12-01-internal-request-replay-authority.md).

## Replica display projections and blob authority

Every `serve`, including replicas with `FLEET_JOBS_ENABLED=false` and disabled
mirrors, runs the display followers. Explorer flags, satellite regions and the
world manifest reload every 5 seconds. Read and installation share a domain
mutex with startup and manual reload. Flags and local overrides come from one
SQL statement. A missing manifest row clears the current document. Startup logs
an unavailable manifest and continues so background jobs can retry. A changed
manifest is read before its bytes replace the held document atomically; a failed
or cancelled replacement read clears the previous document. Metadata changes
for the same CID reuse the held bytes. The follower retries missing bytes even
when the SQL row is unchanged. An absent held document makes the mirror fetch
unconditionally, allowing a lost blob to be restored. Replicas require access
to the shared blob store for the referenced document.

The world index and anonymous Shop pick counts retain their bounded page memos.
Each has a singleton owner revision: `worlds.index_revision` covers index fields
in `worlds.worlds` and `worlds.world_scenes`; `shop.picks_revision` covers
`shop.picks`. `credits.packs_revision` covers `credits.packs`, and Camera's
`camera_reel.withheld_revision` covers the retained `camera_reel.withheld_blobs`
overlay. Transition-table triggers skip empty INSERT/DELETE sets and unchanged
UPDATE projections before taking the singleton lock. World comparisons include
`worlds.name`, `worlds.blocked_since` and scene `world_name`, `entity_id`, `entity`,
`parcels` and `created_at`; mirror bookkeeping and permission/settings changes
alone do not alter index output. Other owners compare affected complete rows.
TRUNCATE conservatively advances the revision. Application, operator, mirror and
import writers share these triggers in their transaction. The singleton UPSERT
orders actual revision changes; rollback publishes nothing. Imports never copy
source revision numbers.

Migration `0104_display_cache_revisions` retains its immutable receipt.
`0105_display_revision_changes` replaces its existing function bodies;
the schema object pass adds the transition-table and TRUNCATE triggers. Existing
no-argument triggers become inert. Steps and object installation commit in one
transaction, so concurrent writers cannot observe partially installed triggers.
Existing rows and revisions are preserved.

Each replica probes these four scalar revisions every 5 seconds. Unchanged
revisions cause no catalogue/page scans. A changed world-index or pick revision
makes existing pages eligible for request-driven refill; retained pages provide
an outage fallback. In-flight fills retain the generation they started with and
cannot become current after a later observed revision. Active packs reload their
small complete row set only after a revision change; reload and local invalidation
share a mutex. Camera reloads the complete retained overlay only at startup or
changed revision; local moderation/deletion callbacks re-read their touched hashes
under the same reload gate, and do not acknowledge the full-set revision. SQL
errors do not acknowledge a revision or destroy an existing
display value. Cached hits do not acquire a SQL connection. Catalogue publication
and order-book keys continue to govern the other catalogue page inputs.

The healthy convergence interval is the 5-second probe interval plus successful
query and requested-page refill time. Probes have a 5-second timeout; this is a
work budget, not a freshness guarantee under SQL outage or pool exhaustion.
World-index and pick refills coalesce requests for the same key; unrelated keys
can fill concurrently through the existing pool. Their memos retain a bounded
number of inactive entries and release excess entries after active fills settle
or are cancelled. Active packs retain their domain reload gate. All three have
a 5-second total wait/refill budget and a transaction-local SQL statement budget
capped at 2.5 seconds, preserving a shorter configured budget. Existing job state reports follower errors. Public metadata projections can serve
retained data during an outage. Content and Explore denylist projections reload
at 5-second intervals; remote denylist sources keep their independent schedules.

Blob reads have a separate authority boundary. Root `serve` attaches its existing
pool to `storage::Denylist` before serving. Storage reads exactly
`content.denylist.id` and `camera_reel.withheld_blobs.hash` by indexed existence
checks in one statement; it writes neither domain. Content owns operator entries
and Camera owns rejection/deletion withholding. Remote source sets remain
independent: release by one source cannot lift another source's denial. Storage
keeps no SQL moderation verdict cache. Each authority check has a 5-second total
budget and caps the server statement at 2 seconds, preserving a shorter caller
statement timeout. A pooled read opens one transaction to scope that setting;
a caller already in a SQLx transaction reuses it and restores the previous setting
after success. Outside a transaction, a passed connection opens one outer
transaction on itself. Errors abort and propagate for the caller to roll back;
a cancelled statement finishes within its server budget before the connection
returns to the pool. The separate timeout setup precedes the authority statement
so PostgreSQL enforces its deadline. Canonical content responses and stored poster
hits establish one authority boundary and reuse a borrowed checked-read handle
tied to that Storage instance and hash; the handle is not a moderation cache.
Conditional responses, HEAD, ranges and redirects pass this boundary before
returning. Entity image and thumbnail routes check entity ids, file hashes and
case-insensitive operator pointer denials together in one statement. Pointer
lookups use the expression index on `content.denylist(lower(id))`; ordinary
content reads use the primary key. Invalid content identifiers are rejected before
SQL. Authority failures return a server error with `Cache-Control: no-store`
(503 on byte routes); missing or denied content remains 404. Camera photo lists
and original/thumbnail alias resolution also read current SQL state. Legacy
Camera redirects encode the object name as one URL path segment and reject
actual separators, controls and dot segments. Reserved characters in legitimate
filenames remain literal object-name characters after URL decoding.
Social's cached conversions check authority before returning original or derived
bytes for recognized content hashes; arbitrary remote media URLs retain their
existing policy. Poster read-through responses check the resulting CID before
returning downloaded bytes.
The authority statement is the read boundary; it cannot retract bytes already
sent or an external origin's own cached copies.

Callers that already hold a connection pass it to Storage's `retrieve_on`,
`file_info_on`, `file_path_on` or `read_range_on`: partial-world staging and reclaim,
world publication thumbnail validation, content history
pruning and corrupt-file eviction, GC pin reads and Social uploaded community content. This preserves the
existing transaction snapshot and avoids a nested checkout, including a pool of
one. Ordinary request paths use the attached pool. Separate standalone Storage
instances without an attached authority retain their explicitly supplied local
source sets; root `serve` always attaches authority. Referral eligibility reads
Explore's local-over-mirror deny decision directly through Explore's owner query.
