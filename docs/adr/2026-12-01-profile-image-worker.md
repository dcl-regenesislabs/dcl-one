# ADR: Profile pictures are drawn by a `catalyst profile-images` process fed by a job table

- Status: Proposed
- Date: 2026-12-01

## Context

`/profile-images` serves a profile entity's `face.png` (256×256) and `body.png` (256×512).
Current clients deploy no snapshot files with a profile, so for a new profile the pictures
exist only once the avatar in its metadata is rendered.

Until now `catalyst serve` rendered on the first request: the route started the engine's
`avatar_render` (or the godot client), one process per entity, one at a time by default, and
the first reader waited for it inside the route's 25 s budget. That put a renderer, a Vulkan
device and seconds of work per avatar into the API process, whose image carries no renderer.

Upstream (`decentraland/profile-images` @ e75cc9a6) renders ahead of requests instead: it
consumes an SQS queue that an SNS topic fills with profile deployments. This repository has
neither. Its content tables already announce every deployment inside PostgreSQL: each
insert into `content.deployments` sends `new_deployment` from a trigger in the inserting
transaction.

The [native social events decision](2026-11-04-native-social-events.md) adds no generic
event bus and no separate service for social events.

## Decision

- **A job row commits with the deployment.** `social.profile_image_jobs` holds one row per
  profile entity to draw. A trigger on `content.deployments` inserts it for every profile
  row, in the inserting transaction, whichever path wrote the deployment (a local
  deployment, sync, the read-through). The rows are the queue. The trigger queues only
  while a worker stamped its presence (`social.profile_image_worker`) in the last seven
  days, so a database no worker serves collects no jobs.
- **The notification only wakes the worker.** Queuing a job sends an empty message on the
  `profile_image_jobs` channel. A worker that missed it finds the job at its next look
  (every 30 s), so nothing depends on a session being subscribed.
- **A worker process of the same binary draws.** `catalyst profile-images` claims jobs
  (`FOR UPDATE SKIP LOCKED`, a lease that runs out if the worker dies, and a token so a
  worker past its lease cannot touch a job another has taken), runs the renderer
  and stores both pictures with the job's closing status in one transaction. Asked to stop,
  it gives its runs 20 s to finish and gives the jobs of the others back, not counted and
  due at once, so a restart or a deploy waits for no lease and uses up no attempt. It has no API
  of its own: it reads and writes PostgreSQL and the blob store directly, as `serve` does,
  so it runs where it can open the node's blob store, from the same `STORAGE_*` settings as
  `serve`.
- **`serve` never starts a renderer.** With `PROFILE_IMAGES_RENDER_ENABLED`, a request that
  finds nothing stored queues a job at the readers' priority and waits for the stored
  picture within its budget. Only a reader who waits is ahead of deployments: when the budget
  ends without a picture the job returns to the deployment line until a reader asks again,
  and the warm-up of listed faces queues there and does not wait. It queues only for the
  profile an address has now: a replaced
  profile is served while its pictures are stored or the origin has them, and is a 404
  after that, since anyone can name an old entity id. The two routes, their status codes and the URLs that profile
  `snapshots` name are unchanged.
- **One renderer run to a worker; the workers are scaled from outside.** A worker starts a
  run when a job is due and none is in progress, with at most `PROFILE_IMAGES_RENDER_BATCH`
  avatars, and a run ends when its avatars are drawn, so an idle worker runs no renderer.
  The worker does not scale itself: capacity is the number of worker pods on the database,
  which the cluster's autoscaler (KEDA) is to set from the backlog. The claim's lease makes
  any number of workers safe, a worker asked to stop gives its unfinished jobs back, and the
  backlog shows in the job table and in the workers' gauges (`profile_images_jobs_open`,
  `profile_images_jobs_oldest_due_seconds`). A run takes a reader's job first and alone,
  then a job that retries alone, then a batch of the others: no capacity is held back for
  readers, so a reader waits for the run in progress at most.
- **Nothing is drawn twice.** The worker closes a job without a render when the profile was
  replaced and nobody waits for it, when its pictures are stored already, when it carries
  its own snapshot files, when it has no avatar, and when another entity was drawn with the
  same avatar (the body shape, wearables, forced categories and the eye, hair and skin
  colours): that entity's pictures are stored for this one. A wearable counts by its URN,
  not its content, so one redeployed under the same URN keeps the pictures drawn with its
  old content until the picture budget drops them.
- **With an origin, only the profiles deployed here are drawn.** A node with
  `PROFILE_IMAGES_ORIGIN_URL` mirrors a network whose pictures that origin draws. Before it
  draws, and before it reuses another entity's pictures, the worker asks the sync sources,
  the peers sync and the read-through read (the DAO catalyst list when sync reads one, in
  place of `SYNC_SOURCE`, which the read-through still reads), for the entity file
  (`GET {source}/contents/{entity}`, with sync's client); a source holds the profile when it
  answers with that file, whose hash is the entity id. A profile a source holds closes
  `skipped` (counted as `origin` in
  `profile_images_jobs_total`), and `/profile-images` serves the origin's picture, or none
  while the origin has none. A profile no source holds is drawn once one source answered 404
  and the others had 2 s more to start a 2xx (one that has started finishes within its own
  limit), so a source that is down or stalls does not hold back the profiles deployed here; when none answers,
  the job goes back uncounted, as after a failed download. Without an origin, or on a node that
  takes no profile from `SYNC_SOURCE` (neither sync nor the read-through on, or no peer named),
  every profile is drawn. A claim asks only about profiles the checks that need no source
  left open, four at a time, each of every source at once, and waits 25 s at most, inside its
  lease; a profile not asked by then goes back
  uncounted, to the next claim (metric outcome `not_asked`).
- **A failure costs the avatar, not the batch.** The renderer writes nothing for a run that
  holds an avatar it refuses, and nothing when it crashes. Each entry of such a shared run
  runs again alone, uncounted. Alone, a job is retried after 60 s, then 120 s, and ends
  `failed` after the third claim; a reader reopens a failed job after an hour, for one more
  attempt. A renderer that could not start, or a worker that is stopped, gives its jobs
  back uncounted. So does a run that ended on a file the renderer could not download (its
  exit 4, decided on 2026-12-07): the avatar is not to blame, so its job waits a minute,
  then twice as long after each further such run up to 32 minutes, and only the ninth in a
  row counts as an attempt. A content server that is down for a while therefore fails no
  drawable profile, and a file a server never sends still ends its job. A read or a store that fails for one job fails that job, not the others
  of its run. What a run wrote before its time limit is kept; stopping the worker kills
  every process a run started.

## Rejected options

- **The notification alone:** PostgreSQL keeps nothing for a session that is away, so every
  restart or reconnect would need a comparison of all active profiles with the stored
  pictures.
- **A reader of `content.deployments` with an id cursor:** no trigger on the write path, but
  ids become visible out of order, so it needs gap tracking for the same job table.
- **Logical replication:** durable and ordered, at the price of `wal_level = logical`, a
  replication role, a slot that fills the primary's disk when its consumer stalls and a
  replication client the workspace does not have.
- **NATS from the writers:** not in the deployment's transaction and not durable; content
  would depend on the comms bus.
- **Keep rendering in `serve` on request:** the first reader of every profile waits for a
  render, and every API replica needs a renderer and a graphics device.
- **A service with its own crate, store and HTTP API:** an internal hop and a second copy of
  the blob contract for one consumer of one table.

## Consequences

- Every profile insert pays a read of the worker's presence row and, where a worker is
  seen, one more insert and one function call in its transaction: about 0.03 ms a profile
  where nothing is queued and 0.11 ms where a job is, on a throwaway database (500 bare
  inserts in one transaction: 90 ms without the trigger, 106 ms and 144 ms with it). Its
  share of a real sync flush is not measured.
- Where a worker runs, a sync writes a job for every profile entity it stores, replaced
  ones included; the worker closes those `superseded` without a render, and `serve`'s hourly
  retention pass drops them a day later. With an origin, each current one costs the worker
  a request to each sync source (about 3.6 KB each) instead of a render. While a
  source is down, a profile only it holds yet (the others behind it) is drawn here, and its
  stored pictures then win over the origin's. While no source answers, the profiles deployed
  here go back as after a failed download (counted as `unsure` in
  `profile_images_jobs_total`); after about two hours of that their runs count, and they can
  end `failed` until a reader's request reopens them. A peer that kept a copy of this node's
  profiles (by syncing from it or proxying it) would hold them too, and they would get no
  picture; sync's peers take nothing from a mirror.
  A reader reopening a job left to the origin costs no request: the worker remembers what
  the sources hold, until the set of sources changes.
- A database no worker serves collects no jobs; a reader's request still queues one. After
  a worker stops, deployments keep queuing for seven days and their jobs are dropped seven
  days after that.
- Profiles deployed while no worker served the database have no job until
  `catalyst profile-images-backfill` queues them or a reader asks.
- The worker needs the node's blob store directory and a Vulkan device, hardware or
  software. Software Vulkan works and is slow: about 10,000 profiles a day on a 16-core host
  with one avatar to a run (`PROFILE_IMAGES_RENDER_BATCH=1`; with the default of eight under
  half of that, and only with a raised run time limit), against about 190,000 with four workers
  on a laptop GPU (see "Measured throughput"). The `apis` image does
  not carry `avatar_render`; the worker's own image does (`infra/containers/profile-images.nix`).
- The worker loads no content denylist. It can draw a profile the store withholds; `serve`
  still refuses to serve it.
- `PROFILE_IMAGES_RENDER_MAX_CONCURRENT` is gone: a worker runs one renderer, so its memory
  and threads are one renderer's, and more capacity is more workers. No autoscaler object
  ships with this change; until one exists, the number of workers is what the deployment
  fixes.
- What scaling the workers has to allow for:
  - a reader waits for the run in progress, up to a batch (about 11 s on a GPU, about 10 s
    for one avatar under software Vulkan), and gets a 503 after 25 s, so where `serve`
    queues readers' jobs at least one worker should stay up;
  - deployments queue jobs only while a worker was seen in the last seven days, so a
    database left without a worker for longer collects none;
  - the gauges come from the workers, so with none running only the job table shows the
    backlog;
  - each worker takes a full batch, so workers do not split a small backlog between them;
  - after a renderer that could not start, a worker claims nothing for a minute;
  - every worker needs the node's blob store directory, so its pods mount the same shared
    content volume as `serve`: a `ReadWriteMany` volume, such as the Amazon S3 Files mount of the
    [node volume layout](2026-11-24-node-volume-layout.md), which every pod on any node reads
    and writes. A volume only one node can attach (`ReadWriteOnce`) would keep every worker
    on the node that holds it, and cap them at that node's capacity.
- The worker answers one health check on its metrics listener, `/health`
  ([readiness](2026-11-24-serve-readiness.md#one-health-endpoint-per-process)): 200 only once
  its loop has reached the database and not after a renderer that could not start, until one
  starts again. `/health/ready` gives the same answer and `/health/live` answers while the
  process is up, until the deployments that probe those paths move to `/health`. The
  listener may bind another address than loopback, so a cluster can probe and scrape it.
- A picture drawn here does not age out: `PROFILE_IMAGES_CACHE_TTL_SECONDS` now applies to
  copies of the origin's pictures only. `PROFILE_IMAGES_CACHE_MAX_BYTES` still bounds both
  kinds, oldest first, and a picture it drops is drawn again when it is next asked for.
  That budget is unbounded by default, so a node that runs a worker should set it, on the
  worker as well as on `serve`: each process sweeps only after its own writes.
- A known gap, left open on 2026-12-07: a reader's wait holds one of `serve`'s 16 picture
  productions for up to 25 s. Sixteen readers waiting on profiles nobody drew therefore
  answer 503 for every other picture that is not stored, those the origin could serve
  included. Releasing the production before the wait would leave waiting readers uncapped,
  each reading the job and the store every 250 ms. The candidates are a separate, larger cap
  for waiting readers, and no wait while no worker was seen recently.
- A reader can reopen a failed job only an hour after it failed, and twice as long after
  each further failure, so profiles the renderer cannot draw cannot be used to keep the
  renderers busy.
- A request for the pictures of a replaced profile that are neither stored nor at the
  origin answers 404, where `serve` used to render them.
- This is a second process of the `catalyst` binary, as `index` and `pulse` are, with one
  table and one consumer, as the content forwarding outbox has. It adds no event bus and no
  service API, so the native social events decision stands.

## Measured throughput

Measured on 2026-12-02 with the hand-run benchmark `profile_images::worker::bench`: the worker with a
release build of `avatar_render`, drawing the 32 newest profiles of the public catalyst. Every phase has
a database and a blob store of its own, and all share one engine data directory.

These figures were taken while one worker still ran several renderer processes itself, up to a ceiling,
and split a backlog evenly between them. Read "ceiling" as that worker's limit: at a ceiling of two or
more one process was kept for readers, so `ceiling - 1` runs drew the backlog. The runs side by side are
what that many workers on one host run now, with one difference: each worker takes a full batch, so a
backlog smaller than the workers' batches together is not split evenly.

On a laptop with a GPU (NVIDIA RTX 5080 Laptop GPU, 16 cores and 32 threads, Windows), no compiler
running:

| One profile, from its deployment row to its stored pictures | Seconds |
| --- | --- |
| Empty engine data (every wearable downloaded) | 4.2 |
| Kept engine data | 1.6 |

| Ceiling | Runs drawing the backlog | 32 profiles drained in | Avatars per second | Against one run |
| --- | --- | --- | --- | --- |
| 1 | 1 | 30.6 s | 1.05 | 1× |
| 2 | 1 (the other slot is the readers') | 29.4 s | 1.09 | 1.0× |
| 3 | 2 | 15.8 s | 2.02 | 1.9× |
| 5 | 4 | 12.0 s | 2.68 | 2.6× |
| 9 | 8 | 11.4 s | 2.80 | 2.7× |

- A run of eight avatars takes 7.5 s alone and 11.3 s beside three others, so this host gains little
  past four renderer processes: 2.7 avatars a second, about 230,000 profiles a day.
- Keeping the engine's data between runs takes a single profile from 4.2 s to 1.6 s.
- With a stand-in renderer that answers at once, the worker and the stores close 200 jobs in 1.2 s
  (166 a second): the renderer is the limit, not the queue.
- In a backlog the median profile has its pictures 8 to 16 s after the worker starts on it.

A second run on the same laptop compared runs of at most eight avatars with one avatar to a run
(`PROFILE_IMAGES_RENDER_BATCH=1`), on 32 other profiles. Its figures are about twice the first run's for
the same phases, and the cause was not established (a browser was busy on the machine, and the profiles
differ), so only its two columns, measured back to back, compare:

| Ceiling | Runs side by side | At most 8 to a run | One to a run |
| --- | --- | --- | --- |
| 1 | 1 | 44.6 s | 95.9 s |
| 3 | 2 | 29.9 s | 52.6 s |
| 5 | 4 | 24.3 s | 30.4 s |
| 9 | 8 | 25.3 s | 21.8 s |

- With a GPU a run of one avatar takes 3.0 s and a run of eight 11.0 s, 1.4 s an avatar. Batches draw a
  backlog up to twice as fast while renderer processes are few, and the two are level at eight
  processes. The default of eight to a run stays.

Measured again on 2026-12-03 with the worker as it is now, one renderer run to a worker and several
workers on one database, on the same laptop with no compiler running (32 profiles; one profile alone took
4.8 s with empty engine data and 1.8 s with kept data):

| Workers | At most 8 to a run | Avatars per second | One to a run | Avatars per second |
| --- | --- | --- | --- | --- |
| 1 | 31.3 s | 1.02 | 69.5 s | 0.46 |
| 2 | 18.5 s | 1.73 | 45.6 s | 0.70 |
| 4 | 14.6 s | 2.19 | 27.5 s | 1.16 |
| 8 | 16.5 s | 1.94 | 20.5 s | 1.56 |

- Two workers draw 1.7 times what one draws and four draw 2.1 times: 2.2 avatars a second, about
  190,000 profiles a day. Eight drew no more, because 32 jobs fill only four runs of eight and the other
  four workers found nothing to claim.
- With one avatar to a run every worker has work, and eight workers reach 1.56 avatars a second: on a GPU
  a batch of eight still draws more per process.
- The worker and the stores alone, eight workers on one database, close 174 jobs a second.

On a GitHub Actions Linux runner without a GPU (Intel Xeon Platinum 8573C, 16 cores, 62 GB; software
Vulkan, llvmpipe), drawing the 12 newest profiles:

| One profile, from its deployment row to its stored pictures | Seconds |
| --- | --- |
| Empty engine data (every wearable downloaded) | 17.4 |
| Kept engine data | 8.4 |

| Ceiling | Runs drawing the backlog (avatars in each) | 12 profiles drained in | Avatars per second |
| --- | --- | --- | --- |
| 1 | 8, then 4 | 347 s | 0.035 |
| 3 | 6 and 6 side by side | 356 s | 0.034 |
| 5 | 3, 3, 3 and 3 side by side | 197 s | 0.061 |

- Without a GPU a backlog of 12 at ceiling 5 takes 197 s, 0.061 avatars a second against the laptop's
  2.68 at that ceiling: about 5,000 profiles a day.
- The workflow gives a run 900 s (`PROFILE_IMAGES_RENDER_TIMEOUT_SECONDS`). The default is 120 s and
  15 s for each further avatar, which every batched run of this table exceeds: at the defaults each
  would be ended at its limit and its unfinished avatars drawn again alone. A run of one avatar fits.
- One profile alone still fits the reader's 25 s budget: 8.4 s with kept engine data, 17.4 s without.
- An avatar costs more in a batch than alone: one profile alone takes 8.4 s, but a run of eight followed
  by a run of four took 347 s, 29 s an avatar. The second run below measures one avatar to a run.
- Two runs side by side drew no faster than one after the other: the software rasteriser already uses
  the cores, so more processes add little there.
- With a stand-in renderer the worker and the stores close 650 jobs a second.

A second run on such a runner (AMD EPYC 9V74, 16 cores; 12 other profiles) compared the two run sizes.
One profile alone took 14.8 s with empty engine data and 8.1 s with kept data.

| Ceiling | At most 8 to a run (avatars in each run) | One to a run |
| --- | --- | --- |
| 1 | 433 s (8, then 4) | 121 s |
| 3 | 366 s (6 and 6 side by side) | 103 s |
| 5 | 234 s (3, 3, 3 and 3 side by side) | 99 s |

- Without a GPU one avatar to a run draws a backlog 2.4 to 3.6 times faster than batches do: a run of
  one takes 10 s, where a run of eight and a run of four took 433 s together, 36 s an avatar.
- That is 0.10 to 0.12 avatars a second, about 10,000 profiles a day, against 2,400 to 4,400 with this
  run's batches under the 900 s limit. Set `PROFILE_IMAGES_RENDER_BATCH=1` on a host without a GPU.
- More renderer processes add little there: four side by side take 31 s a run against 10 s for one
  alone, so ceiling 5 drains the backlog 18% sooner than ceiling 1.
- Runs of one avatar, 10 to 31 s, fit the default time limit of 120 s; the batched runs do not.

The runner's figures come from the workflow *Profile images / Benchmark*, which runs the benchmark on such a
runner when a pull request gets the label `profile-images-benchmark` and writes its report to the run's
summary. The two hosts drew different profiles, the newest at the time of each run.
