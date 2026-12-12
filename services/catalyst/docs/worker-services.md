# Worker services

A worker service is a process of the `catalyst` binary that claims jobs from a PostgreSQL table and
does slow work outside `serve`, with its own subcommand, CI and deployment, and its own image when
8.1 calls for one. Make work a worker service, rather than a leased job inside `serve`
(`DATABASE.md` *Fleet job leases*), when a crash, a setting or a dependency must stay off the API's
pod, or when its capacity scales apart from the API's. The first is `catalyst profile-images`
(`services/catalyst/social/src/profile_images/`, [decision](../../../docs/adr/2026-12-01-profile-image-worker.md)).

A builder reads every rule; a reviewer reads the review section and the sections its walk selects,
with the headings as the index. Each rule carries its reason, so it holds for a worker that does other
work. **Pass** is what a reviewer checks; *Example* cites existing code or a section that shows the
rule, in the first worker where it can. The **host class** is the kind of machine the pods run on:
processor architecture, cores, and whether it has a GPU. Settle 7.1, the scaling model of 9.2 and the
placement half of 9.3 through the
[design feasibility gate](../../../docs/design-feasibility.md) before building; their measurements
are taken once the worker runs.

## Worker service review

Root `AGENTS.md` says which changes take this review. A reviewer in fresh context reads the whole diff
against its merge base and the final head's CI results, never the implementer's transcript. Walk, from
the diff (its paths and its text):

- a numbered section from 1 to 10, when the diff adds or changes its subject (a `serve` answer for
  the worker's output is section 10's);
- section 11 and rule 12.3, when code or tests change;
- section 12, when a workflow or a build input changes;
- section 13, when what ships changes: the image, the schema, settings or endpoints;
- rule 14.1, when the diff adds or changes a sentence that states behaviour;
- rule 14.2, at the first review and after a base merge;
- for a diff of documentation only (module docs in `.rs` files included), instead of the bullets for
  sections 1 to 13 and rule 12.3: the rules whose **Pass** cites the text it changes (for example the
  workload section, the decision record, the module docs or the deployment docs).

Nothing else is walked, and rules outside the walk are not listed. For each rule walked, read first the
evidence the pull request states for it (the implementer gives it per rule), and open code
only where a rule has none or the evidence does not show its Pass. Where a Pass names a test, open
the test's body and confirm it asserts the claim (11.1). Each rule gets **pass**, **gap**,
**unverified** (with the smallest observation that would settle it) or **not applicable**. A figure
or proof that needs the running worker, a deployment or production-size data (1.2's measured share,
2.4's `EXPLAIN`, 6.2, 9.2, 9.3, 10.1, 10.2, 13.1) is unverified until observed, naming the run that
will give it, and a gap only when no such run is planned. Report each gap as the claim, `file:line`,
the mechanism, a concrete fix and the rule number, and each unverified rule with its observation;
then one line of the rule numbers that pass and one of those not applicable. Keep exploitable
findings in the private review workspace, never in tracked files
([catalyst rules](../AGENTS.md#rules)).
The review passes when every gap is fixed or decided by the user and every unverified rule is
reported to the user. A gap goes to the user, who decides; an unresolved gap is open, not accepted.

## 1. Feed and job table

- **1.1 Queue in the writer's transaction.** When the work follows rows another module writes, insert
  the job in the source row's transaction, by a trigger at the table when several paths write. Notify
  only to wake workers, and only when a row changed; a poll finds what a notification missed, since
  PostgreSQL keeps none for a session that is away. **Pass:** the `DATABASE.md` workload section lists
  every path that writes the source rows; the enqueue runs in that transaction; the notification sits
  in the changed-row branch; the worker polls. *Example:* `social.enqueue_profile_image_job`.
- **1.2 Queue only work this node should do.** Gate the feed on a presence row the workers refresh, so
  a database no worker serves, or a node filling its tables from peers for the first time, piles up no
  jobs. Gate the feed or the claim on whether this node owns the work: under the mirror posture,
  synced rows arrive through the same writes. Rows from before the first worker get an idempotent,
  time-bounded backfill command. **Pass:** tests: a sync into a database with no recent presence
  queues nothing, and a first sync with a worker present queues only work this node owns; under the
  mirror posture, the decision record gives the measured share of work syncing queues and what is
  processed; when rows predate the worker, a test runs the backfill twice and finds no second job, and
  it stops at its time bound. *Example (the presence gate only):* the trigger function `social.profile_deployed`.
- **1.3 Register the structure in the same change.** Register and measure a trigger into another
  area's function as `DATABASE.md` *Triggers across areas* says, on the heaviest real writer too (a
  sync flush). Classify in `services/catalyst/storage/src/gc.rs` each new text, JSON or array column
  whose name says hash, cid, entity id, thumbnail or image.
  Change a schema object as *Bootstrap, schema versions and local writes* says: the object pass
  creates only what a database lacks. **Pass:** `tooling/table-edge-check.py`,
  `tooling/migration-immutable-check.py` and the storage test `catalog_is_complete` pass; the workload
  section gives the trigger's cost on bare inserts and on the heaviest writer, or says it is unmeasured.

## 2. Claims, leases and clocks

- **2.1 Fence every claim.** Claim with `FOR UPDATE SKIP LOCKED`, a lease and a fresh token; every
  statement that ends or returns a claim matches status and token and checks the rows it changed, so
  a worker past its lease changes no row another holds. **Pass:** tests: two claims never share a job;
  a late holder's close, fail and give-back each change nothing and report it.
- **2.2 Write the lease as a sum** of every step from claim to close at the shipped limits (checks
  before the work, external calls, the work, per-item stores) plus a margin, or renew it. **Pass:** the
  module doc gives the sum and the code sets the lease from those configured terms.
- **2.3 One clock rule.** Every time a job row stores or compares (lease end, retry delay, `updated_at`,
  dueness, retention age) uses the database's clock, or the later of both, so a lagging worker neither
  shortens a lease nor reopens work early. **Pass:** a test with a lagging worker clock; tests read
  "now" from the database or allow seconds of skew.
- **2.4 Index each claim.** Each kind of claim gets its own statement with literal predicates that
  match a partial index, and every lookup over past jobs an index on its filter and sort: under a
  generic plan a bound flag reads the whole backlog. **Pass:** `EXPLAIN (ANALYZE, BUFFERS)` on a
  production-size backlog, in the workload section. *Example (the statements and partial indexes):*
  `DATABASE.md` *Profile image jobs workload*.
- **2.5 Make effects outside the database safe to repeat.** A token fences rows, not an email sent or
  a call made, and a claim can be taken again while the first still works. State whether the work is
  at-least-once; give each external effect an idempotency key, or read the claim again just before it;
  size the lease so one effect cannot outlive it. **Pass:** the workload section states the delivery
  guarantee and each effect's guard. *Example:* `DATABASE.md` *Email outbox claims*.

## 3. What a job's attempts pay for

- **3.1 Charge attempts to the job alone.** List every way a claimed job can end and classify each
  failure by its cause. A failure the input causes (refused, too large, wrong format) counts. A crash
  of the external process counts when the job ran alone, since it cannot be told from its input (so a
  host too small for one job fails its jobs), and a shared run is retried alone (3.2); a panic of the
  worker's own run cannot be attributed and leaves the claim of every job in it counted. A process
  that cannot start is uncounted, and the worker claims nothing for a while and reports not ready:
  the next jobs would meet the same host. An outage of a shared dependency (network, store, peers) is
  uncounted, waits on its own capped backoff and counts only after a bounded run of them in a row; a
  database that is down is uncounted too and reports not ready, since the count is written there. A
  stop is uncounted and due at once; a lost lease writes nothing and is logged as lost. So a short
  outage fails no job, and a job that can never pass still ends. **Pass:** the table is in the module
  doc with a row for each ending named here, one test per row at the production attempt limit.
- **3.2 Fail one job, not its batch.** Each claimed job ends closed, failed or returned by its own
  statement. Retry each entry of a failed shared run alone, uncounted, and count failures only on a
  job run alone (a panic of the worker's own run excepted, 3.1), so a bad input blames no neighbour
  and one that keeps crashing still ends `failed`. **Pass:** a test with one bad entry in a batch; a
  job whose run panics every time ends `failed`, the panic leaving its claim counted and clearing
  only the worker's own note of what it holds.
- **3.3 Bound every counter.** Cap every backoff exponent and interval (an uncapped one overflows and
  fails the failure write), reset failure counters on success and clamp attempts on reopen.
  **Pass:** tests of the cap at the largest count, of the reset and of a reopen after failure.

## 4. Public request paths that create or reorder work

- **4.1 Queue from a request only what should be worked.** Where an unauthenticated request creates,
  reopens or raises a job, it queues only current inputs (anyone can name an old id), backs a reopen off
  by past failures counted from the last one, sends no outbound request per call, and its jobs have
  their own retention. **Pass:** a test repeats the request and sees no new job, attempt or outbound
  call.
- **4.2 Keep the top priority for blocked callers.** Only a caller who waits gets the waiting priority,
  dropped when the wait ends; speculative work such as a warm-up queues at normal priority. **Pass:**
  the claim order is written down; tests show speculative work lifts no queued job and a retry is
  claimed within one run while a backfill waits. *Example:* `jobs::demote`, and the warm-up's
  priority in `social/src/profile_images/produce.rs`.
- **4.3 Wait without holding a shared slot.** A request that waits for a worker releases its permits
  first, or waits under a cap sized for waiters, and does not wait while no worker was seen.
  **Pass:** for each permit, pool and slot on the path, a test or the code path shows it released
  before the wait, or the separate cap.

## 5. Worker loop, stop and health

- **5.1 Stop within the platform's grace.** On the stop signal claim nothing more (the wait prefers
  the stop; every database wait before the give-back is bounded or races cancellation), let the run
  finish for a grace, then end it and give its jobs back by token, uncounted and due at once, in one
  step with a bound of its own that cancellation does not cut. **Pass:** the total from the signal,
  database waits included, fits the termination grace the deployment docs state; a test stops a
  worker mid-run, with the database slow, and finds its jobs queued uncounted.
- **5.2 One health endpoint, set where the dependency is reached.** Answer one `/health` on the worker's
  listener ([one health endpoint per process](../../../docs/adr/2026-11-24-serve-readiness.md#one-health-endpoint-per-process)),
  setting each readiness flag only where the code reaches that dependency. Start the listener first; a
  dependency that is down, the database included, is reported as not ready, and start-up exits only on
  a configuration error or a schema mismatch (`DATABASE.md` *Bootstrap, schema versions and local
  writes*). Liveness depends on nothing outside the process. **Pass:** tests: a job that never reaches
  the dependency leaves readiness unchanged, and a worker started with the database down answers not
  ready instead of exiting; the liveness handler reads nothing outside the process.
- **5.3 Load what `serve` loads.** For each concern shared with `serve` (storage settings, content
  policies such as a denylist, identity and peer URLs, secrets, pool size, ports), the worker loads the
  same values, or the difference is intended, logged at start when it turns a feature off, and set in
  the dev stack (`tooling/dev.py`) and the deployment docs. **Pass:** the PR lists each concern with the
  setting each process reads; every difference that turns a feature off has a start-up log line, and
  every difference a dev-stack entry.

## 6. An external process the worker runs

- **6.1 Write the exit contract by the caller's action:** done, input refused (counts), a dependency
  failed and may pass later (uncounted retry). Outputs completed before the exit are kept whatever
  the code; a code outside the contract with nothing produced is a crash, charged as 3.1 and 3.2
  say. Write it on both sides, decide in one function with a table test, test how per-item results
  combine, and merge a contract change in the process before the worker that relies on it. **Pass:**
  both sides' tests pin the numbers. *Example (the deciding function and its table test):*
  `fault_of` in `social/src/profile_images/render.rs`.
- **6.2 Retry blips inside the process,** from an explicit list (for HTTP, for example: 5xx except 501,
  408, 425, 429, connection and body errors); a failure that recurs identically on every run is
  permanent. Log external failures with their full cause chain. **Pass:** against a stand-in that fails
  N times then passes, the output is complete and the stand-in counted the requests; the PR lists each
  upstream a real run reached, with the setting that points at it.
- **6.3 Leave nothing behind on any exit.** Run the process in its own process group, with the group and
  its scratch directory in drop guards; name scratch per run, not by process id (each pod's worker has
  the same one); write outputs to a temporary name and rename; keep outputs completed before a timeout;
  turn core dumps off; bound the process's waits below the caller's timeout; derive sweep ages from the
  run limit. **Pass:** a test per exit path (success, limit, error, stop, panic) finds no process and no
  scratch left. *Example:* `Group` and `Scratch` in `social/src/profile_images/render.rs`.
- **6.4 Size and place by the container.** Size every thread pool from the container's CPU limit, not
  the host's processors. Point `HOME`, temp and every library cache at pod-local paths, apart from the
  caches kept between runs. **Pass:** the PR lists each thread pool and the setting that sizes it; the
  end-to-end check asserts that the shared volume holds only outputs, and that `HOME`, temp and the
  library caches resolve to pod-local paths.

## 7. Shared storage, budgets and retention

- **7.1 Settle storage access first.** Decide how workers reach `serve`'s storage before planning
  placement: a volume only one node can attach pins every worker to that node. Copy the serving pod's
  shared-volume conventions (mount path, ownership, init steps, security labels). **Pass:** the
  decision record states the path and its placement consequence.
- **7.2 Enforce budgets on every writer.** Each process that writes to a budgeted store enforces the
  budget after its own writes and counts a shared blob once; an unbounded default is an explicit
  deployment step on every writer. **Pass:** the sweep runs in each writing process; a test with two
  rows on one blob counts it once; the deployment docs name the setting for each writer.
- **7.3 Give outputs a lifetime and a provenance.** Decide how long outputs live apart from any cache
  TTL, and record where each came from, so a copy is never promoted to an original. A worker that
  reuses outputs reuses one only when it reads back, and hashes every input that changes it, a missing
  value encoded distinctly, with a version raised when the hash or the output changes. **Pass:** the
  decision record states the lifetime; the provenance column exists; tests cover an unreadable output
  and a missing input.
- **7.4 Retire every row.** Size retention against the worst-case enqueue rate, repeat its predicates in
  the outer `DELETE` so it spares a row just reopened, and give every status and priority a rule,
  claims whose lease ended long ago with no worker left included. **Pass:** the workload section has a
  retention line per status and priority; a test reopens a row during retention.

## 8. Image

- **8.1 Own image when it carries a heavy dependency,** so `serve`'s stays small. Check it as production
  runs it (read-only root, no capabilities, a tmpfs for temp); strip build-tool references and record
  the size; fail the build when a runtime file it relies on moves; where the best setting differs by
  host class, set the image's value and document both. **Pass:** the image check runs hardened; the PR
  gives the size; the build asserts the runtime files it needs.
- **8.2 An init as process 1** when the worker's children start processes of their own; otherwise each
  run can leave a zombie until spawning fails. **Pass:** the end-to-end check asserts the init is
  process 1 and finds no zombie after several runs. *Example:* `tini` in
  `infra/containers/profile-images.nix`.
- **8.3 Build from the owner's recipe.** When the image builds another team's code, import that team's
  build definition instead of copying it; each new file gets the owner of what it builds
  (`ownership.json`, then `python3 tooling/owners.py`). **Pass:** no build setup is copied;
  `python3 tooling/owners.py --check` passes, and the PR names the `ownership.json` area that covers
  each new file.

## 9. Metrics, capacity and placement

- **9.1 Signals that outlive the workers.** Declare metrics through `library/dcl-metrics`, one scrape per
  process ([shared metrics](../../../docs/adr/2026-11-24-shared-service-metrics.md)), and keep the
  backlog readable from the job table with zero workers. **Pass:** a query for the backlog works
  without a worker; the PR names who scrapes the worker and which alert fires when backlog or failures
  grow.
- **9.2 Scale from outside.** A worker runs one unit of work; capacity is the number of workers, set by
  the platform from the backlog. Measure throughput against the number of workers before choosing a
  batch size (one worker takes a whole batch). **Pass:** the decision record gives that measurement and
  the minimum worker count with its reason.
- **9.3 Size from the target host.** Place the worker by host class, and time one job phase by phase (a
  fixed wait is a suspect when it covers background work). Measure CPU, threads and memory of one run
  on the host class at the pod's limits, from a release build on an idle host. Request the measured use,
  keep the limit within what a node can spare and a CPU-bound worker off nodes of latency-sensitive
  services, decide whether node consolidation may interrupt a run, and size the database pool.
  **Pass:** each figure in the decision record names its host, run and settings that differ from
  production, on the pods' host class.

## 10. Consumers of the output

- **10.1 Outlast the worst case.** List every consumer of the output (clients, CDN, other services) and
  every other user of code the worker changes. Each consumer retries for longer than the worker's
  worst-case queue and run time on the host class, and its first wait outlasts any failure memory below
  it. **Pass:** the PR gives each consumer's retry window beside the measured worst case, and each
  window is the longer; each other user of the changed code is built and tested.
- **10.2 Mark "not yet" answers `no-store`.** Every answer that can change once the work is done or a
  dependency recovers (not produced yet, unavailable, a transient failure) carries
  `Cache-Control: no-store`; a permanent refusal may be cached. Verify it through the real CDN after
  deploy: a CDN rule can override the origin. **Pass:** a test per answer reads the header, and the
  deployment list carries a CDN header check with an owner; after deploy, the proof (13.1) shows the
  CDN passing it. *Example:* `social/src/profile_images/images.rs`.

## 11. Checks

- **11.1 Tests that fail without the change.** Break what each new test names and see it fail. Expected
  values come from outside the code under test, limits are production limits, a test without its
  database (`CATALYST_TEST_DATABASE_URL`) says it was skipped, and shell assertions are separate
  commands: under `bash -e` a failure left of `&&` does not stop a step. **Pass:** the PR names, per new
  test, the change that made it fail, and shows the database was there: the scratch-database lines of
  a `cargo test -- --nocapture` run, since a test that returns early without it still reads `ok`.
- **11.2 An end-to-end check of the image it ships in.** Run the worker's image beside `serve` on one
  database and the shared storage, drive every feed path, and assert the served result, the process
  tree and the files on shared volumes. Evidence lines are assertions, diagnostics never hide the first
  failure, live inputs are screened through the external process with the skipped ones listed, and a
  network dependency is stubbed or pinned, or its failure is named as its own and retried. **Pass:** a
  run on the final head, its assertions listed.
- **11.3 A benchmark apart from correctness.** The benchmark runs in a job of its own, bounds its waits
  apart from the service's backoff, and reports an input it gave up on or a phase it skipped without
  aborting. Update it and the end-to-end check in the change that adds an outcome. **Pass:** a benchmark
  run, in its own job, whose report lists skipped inputs and phases.

## 12. CI

- **12.1 Build each artefact where it can break.** Each shipped artefact (the worker, the external
  process with its shipped features, the image) has a job that builds and exercises it without a label
  on pull requests that touch its inputs, on every platform its shared code builds for, on a runner
  whose memory and time fit the build. A pull-request path filter covers every input, or a comment
  beside it names the inputs left out and why. Every list that names inputs (CI path lists, hash
  manifests, ownership) changes with the files. **Pass:** the PR names the job per artefact; each
  filter matches the inputs or carries its comment.
- **12.2 Prove a new workflow first.** Run its scripts locally or by dispatch on the branch, exercise
  the publish path before the first publish from `main`, key concurrency so one label or push cannot
  cancel another's long run, and report label-only jobs apart from required checks, with their head.
  Write caches from the default branch only, and a cache that ends up in a published image only from
  trusted code; hand artefacts between jobs within one run; persist no token in a checkout of
  pull-request code; a job that only speeds CI up is never needed for a correct build. **Pass:** a run
  of each new workflow on the branch, linked in the PR.
- **12.3 Run the repository's checks on the commit.** Commit locally, then run
  `python3 tooling/ci-local.py run` (it checks the committed head, not the working tree) and
  `python3 tooling/table-edge-check.py`, which `ci-local` does not run. Name each workflow the diff
  triggers that `ci-local` has no step for (a worker's own image and benchmark workflows) with its CI
  run on the head. After each merge of `main`, apply its new checks and start-up rules to the branch's
  files. **Pass:** both outputs, and the run of each named workflow on the final head.

## 13. Release and deployment

- **13.1 Track the deployment from the first change.** The PR carries a **deployment list**: image,
  publishing, release pin, manifest, configuration and secrets, probes, scraping and alerts, feature
  switch, backfill, the CDN header check (10.2) and the URL each environment sends clients to. After
  deploy, prove it with a fresh real input through the public path. **Pass:** in the PR, every item
  has a state and an owner; after deploy, the proof is recorded with what it did not observe and
  what happens to work from before the worker.
- **13.2 Ship from the schema owner's commit.** A worker on `serve`'s schema ships from the APIs image's
  commit ([images](../../../infra/containers/README.md)), and schema migrations stop or exempt it like
  any database client. A slower image joins the live release once published; every wait for it is
  bounded, visible outside the run summary and names what to re-run. **Pass:** the deployment docs state
  the pairing, the migration step and each wait's bound.
- **13.3 Raise what it changes.** List each accepted decision the new process contradicts and raise its
  amendment as a decision for the user; label working assumptions. **Pass:** the worker's decision
  record links each one, and each amendment records the user's verdict.

## 14. Documentation and merge

- **14.1 State behaviour where it is true.** Every behavioural sentence the change adds (module docs,
  decision record, `DATABASE.md`, `infra/containers/README.md`, the PR) holds at the shipped defaults,
  and every place that states a behaviour changes in the same commit. **Pass:** each such sentence maps
  to a code path or a measurement at the shipped defaults.
- **14.2 Two gates.** Approval and the exact head's required checks are separate gates
  ([PR merge verification](../../../docs/pr-merge-verification.md)). Keep stacked branches short.
  Ask for a whole-diff review once code, image and workflows are in, and after a large base merge: a
  review of the newest commit misses older defects. **Pass:** the whole-diff review names its head; the merge
  candidate's verification (checks added on the target since the branch was cut included) is the
  merge step's, not the review's.
