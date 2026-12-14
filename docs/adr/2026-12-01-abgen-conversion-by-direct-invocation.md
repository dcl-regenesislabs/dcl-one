# ADR: Locally published entities are handed to abgen by direct invocation

- Status: Accepted
- Date: 2026-12-01

## Context

Scenes, wearables and emotes are converted to asset bundles by abgen, an external generator that
runs as an AWS Lambda function. The function reads an entity from a content server's address and
writes its bundles. It has to learn which entities this node published itself: an entity synced
from another catalyst or mirrored from another worlds server is that server's to convert.

The node already commits each local publish in one database transaction and announces it on the
`new_deployment` and `world_authority` channels. It has no message-bus client for the hand-off and
needs none: one function receives the work.

## Decision

**The node hands a locally published scene, wearable or emote, and each scene of a world it hosts,
to the abgen function by invoking it directly.** An operator turns the hand-off on with one setting, `ABGEN_LAMBDA_FUNCTION`, the
full ARN of the converter function dedicated to the node's direct invocations: the same image as the
queue-fed converter, with its own small reserved concurrency, so the node's traffic cannot take the
queue-fed converter's capacity. When that function is at its cap, Lambda holds asynchronous events
and retries them. Empty, it is off under every node posture. It requires `PUBLIC_URL`, which
builds the content address the function receives. The function accepts only content hosts on its
own allowlist, by exact host match, so a change of the node's public host reaches that allowlist
first: otherwise every send is still answered 202 and every conversion fails inside the function.
The node refuses to start with the setting and
no `PUBLIC_URL`, no `ABGEN_RESULT_CDN` (an `http(s)` URL, no default under any posture, since the function and its store are deployment facts that belong together), or a value that is not a Lambda function ARN, or no AWS
credentials.

**The queue is a Postgres table, `ops.abgen_conversion`, one row per entity.** A leased job
(`abgen-conversion`, one `serve` process) fills it with a reconcile over `content.local_entities`
with `content.deployments` (the scenes, wearables and emotes), and over `worlds.world_scenes` rows
with no `mirror_source`. The publish path writes no queue row: it records the provenance row the
reconcile reads, for a scene, a wearable and an emote. The job wakes at once on the node's own notifications and also
reconciles every minute: a notification only wakes it, and the reconcile reads the tables. Entities
synced from other catalysts and mirrored worlds are never queued, nor are scenes of a world an
operator blocked.

**Held entities are not sent.** After a row is claimed and before the invocation, the job skips an
entity whose id or one of whose pointers is on the content denylist, and a world scene whose world is blocked by an operator
or on the name deny list, because the node does not serve them and the function would only fail.
The checks use the denylist and name deny list instances the node's routes consult, since the remote
denylist and the name normalization exist only in the node's process, not in SQL. A skipped row
ends `skipped`, its attempt uncounted and with no invocation, and does not count as `failed`. The
catch-up sweep deletes it after an hour, so the reconcile queues the entity and it is checked again
without a new publish. The reconcile itself leaves out an entity the operator's denylist table
lists (id or pointer), so that cycle runs only for the remote lists, which exist in memory alone.

**One send is one asynchronous Lambda invocation.** A signed `POST` (AWS Signature Version 4,
`X-Amz-Invocation-Type: Event`) carries `{"entityId", "contentServerUrl"}`:
`<PUBLIC_URL>/content` for a Genesis scene, a wearable or an emote and
`<PUBLIC_URL>/worlds-content-server` for a world scene. Lambda answers 202 once it queued the event. The node sends one request at a time, at most
one a second; that gap paces the sends, not the conversions running in the function, whose
concurrency the function's reserved cap bounds. A retryable failure (408, 429, 5xx or a connection that could not be made) and a refusal of the configuration (any other 4xx, or no credentials) are not the
entity's, since the request is the same two strings for every entity and such an answer describes
the function, the network or the identity: the row stays `queued`, its attempt uncounted, and all
sending pauses with a delay that doubles from 10 s to ten minutes and starts over after the next
accepted send, so an outage of any length fails no row. A timeout or a connection that broke after it was made may have reached the function, which may have queued the event: the row stays `queued` and sending pauses the same way, but the attempt is counted, so a row whose answers keep being lost ends `failed` at the attempt bound. A pass ends at its first paused send. Any other answer
(a status that is no success, 4xx or 5xx) ends the row `failed`. A stored error for a 4xx answer
holds the status and the error type only, never the body. The request is signed in the process,
without an AWS SDK: the hand-off needs one operation, the dependency tree has no AWS SDK crate (the
lockfile's `aws-lc-*` entries are the TLS crypto provider), and a signature over `hmac` and `sha2`,
which the tree already has, is checked against AWS's published test vector. Credentials come from the
container credentials endpoint that EKS Pod Identity provides (`AWS_CONTAINER_CREDENTIALS_FULL_URI`,
`https`, or `http` at a loopback or a container credentials address; the relative URI variable is
not read), else from `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.

**Delivery is at least once.** A send is bounded at about 20 s (a 5 s credentials read and a 15 s
request) and skips its pacing wait on shutdown, so it normally finishes before the process stops.
A process stopped mid-send, or a `finish` that fails after a 202, sends the entity again when its
claim expires. Only a claim whose outcome was never recorded keeps its attempt, so a row claimed
more than 12 times that way ends `failed` unsent, for an operator to requeue. The function treats a repeated entity as already converted.

**A 202 is acceptance, and the node verifies the result.** Lambda retries a failed asynchronous
event twice and then drops it, and nothing tells the node, so `sent` only means the event was
accepted. The leased job reads the upstream asset-bundle CDN (`ABGEN_RESULT_CDN`, the address the function publishes to, over HTTP
with the node's guarded client, no credentials, and not through the node's own `/ab-cdn` route,
which caches an absent answer; `ABGEN_UPSTREAM_AB_CDN`, the upstream of `/ab-cdn`, is another CDN) for the manifests `manifest/<entityId>_mac.json` and
`manifest/<entityId>_windows.json`. The converter writes a platform's manifest after that
platform's bundles, also for a scene with no convertible model, and a world scene, a wearable and
an emote use the same keys (the converter's wearable lane, `lambda/src/output.rs` at commit
`2ffe978`, read and not checked against a published wearable manifest), so both manifests answering 200 with an `exitCode` of 0 or 12 means the conversion
finished. The rule comes from the converter, `decentraland/abgen` at commit `66774a1f42d5`:
`crate/src/manifest.rs` (manifest fields, exit codes), `crate/src/live.rs` (the manifest key and its
write after each platform's bundles, whatever the bundle count), `lambda/src/output.rs` and
`lambda/src/notify.rs` (the failure manifest). It has been checked against one published manifest,
not against a full run. A failure tombstone has another code and is not a result; one whose
`Last-Modified` header is later than the send is that send's final answer, so the row is sent again
or, after the last send, ends `failed` without waiting out the hour and without holding an awaiting
slot meanwhile. It is final only when no earlier send can still be running: a row counts the sends answered by a failure manifest (`answered`), and a tombstone answers the current send when every earlier one was answered so; after a send that the window ended, which the function may still run, it counts as not yet. A tombstone with no readable date, or an earlier one, counts as not yet. The Bevy lane's manifest is not
read: its failure does not fail the job. The first check comes five minutes after the send, then
one every five minutes, a few rows at a time and a bounded number of requests a second. A result
found ends the row `converted`. None an hour after the send queues the row for another send; after
three sends the row ends `failed` ("no result appeared after 3 sends") and counts in
`abgen_conversion_failed_rows`, for an operator. A 404 or 403 means not yet. Any other answer, a
transport error or an unreadable manifest is unknown: nothing is counted, the row is checked again
later, and a window that passed without an answer sends nothing again; a result still unreadable three
hours after the send ends the row `failed`, so rows the CDN never answers cleanly cannot hold the
awaiting slots. While 50 rows await a
result no row is claimed, and while 10 rows of one owner (the world's name, the deployer's address for a Genesis scene, or that address followed by `:items` for a wearable or an emote) do, none of that owner's, so one publisher cannot take every slot: a collection's items are sent ten at a time and do not hold back the same deployer's scenes. While 30 of the awaiting rows are wearables or emotes, no other item is claimed, so scenes keep 20 slots whatever items wait for a result that never comes (below). A backlog reaches the function at the pace it converts, not as a
queue of events that Lambda may drop. A verified row is kept while its entity is active and swept
with the entity, as a `sent` row is.

**An entity another content server also holds is not this node's to convert.** The function is
configured with the content servers whose entities their own pipeline converts, and refuses an
entity one of them holds (`refused: owned-by-another-content-server`), writing no manifest and no
failure manifest. The invocation is asynchronous, so the node does not see the refusal, and it asks
no other content server. Such a row is verified as any other: it ends `converted` when the owning
server's pipeline publishes the manifests at the same keys of the results address, and `failed`
("no result appeared after 3 sends", about three hours after the first send) when none appears. An
entity only this node holds passes the check. This applies to every kind of row; it matters most
for a wearable or an emote deployed here and to the listed servers. A node that forwards its local
deploys (`CONTENT_FORWARD_UPSTREAM_URL`) to a content server the function lists puts nearly every
local entity there seconds after its commit, before the function checks, so its rows wait out their
three sends and end `failed` unless that server's pipeline publishes at the same keys: such a node
does not turn the hand-off on, or its function does not list that server.

**A read-only route reports the counts.** `GET /abgen-conversion/status` answers
`{"enabled", "open", "oldestOpenAgeSeconds", "awaitingVerification", "failed"}`, counts only, with no
entity id and no error text, unauthenticated and cached for ten seconds, on every `serve` replica
from the table. A scheduled check outside the node can ask whether conversions are stuck without
credentials.

**The node publishes to no message bus.** Delivery is a call to the function that converts.

**Relation to the world reprocess hand-off.** `POST /reprocess-ab` (`worlds::core::reprocess`, behind
the admin bearer) is an operator's batch request: for the scenes of named worlds it asks the local
abgen runtime (`ABGEN_ADMIN_URL`, a loopback address) for each platform's manifest, and that runtime
converts a manifest it does not hold before it answers. It is used for a deliberate reprocess of
world scenes and keeps no state. This hand-off is automatic and continuous: it covers every locally
published Genesis and world scene, wearable and emote, keeps a row for each, verifies the result and resends. The two do
not share state, and both can ask for the same entity: each converter treats an entity whose manifest it holds as already converted.

## Consequences

- The invoking role needs permission to invoke the function, and the function must allow it. Both
  are deployment configuration.
- A terminal row of an active entity is kept, since deleting it would queue the entity again. The
  catch-up reconcile sweeps, a bounded batch at a time, the terminal rows of entities that are no
  longer active, so the table holds the node's active local scenes, wearables and emotes plus the open rows. An operator
  requeues a `failed` row by updating it.
- A deploy to the write API records `content.local_entities` provenance for a scene, a wearable and
  an emote, so the hand-off covers those and world scenes. A profile, a store and an outfits entity
  record none and are never queued. An entity deployed before its type recorded provenance has no
  row and is not queued until it is deployed again.
- Provenance of a wearable or an emote changes no other reader. The history prune and the sync
  check for an overtaken entity keep their rule for scenes only
  ([content history retention](2026-11-20-content-history-retention.md)): a superseded local wearable
  or emote is pruned as a peer's is, and its provenance row is deleted with it. Unpublish, the
  places derivation and the snapshot and history filters read tombstones or scenes. `/audit` shows
  the provenance of a local wearable or emote, with the column's default `origin`.
- A row whose entity a listed content server also holds, and whose result that server's pipeline
  does not publish at the same keys, ends `failed` after three sends and counts in
  `abgen_conversion_failed_rows`. The node cannot tell it from a dropped conversion.
- One request is in flight, at most one a second: a node's history is sent over time, and an
  unreachable function costs one bounded send each pause, the pause doubling to ten minutes. How many conversions run at once is
  the dedicated function's reserved concurrency, not the send gap; events above it wait in Lambda.
- Moving the node's public host needs the function's content host allowlist updated first.
- The `abgen_conversion_*` series report sends and verifications by outcome, the open rows, the
  rows awaiting a result, the oldest open row's age and the failed rows
  ([metrics](../../services/catalyst/docs/metrics/abgen.md)).
- Verification depends on an external CDN, so the [design feasibility gate](../design-feasibility.md)
  applies. Outcome: a conversion that fails after Lambda's retries ends `failed` and is visible,
  not silent. Workload: tens of local publishes a day and a backlog sent at one a second, verified
  at most five rows a pass, two requests each, a pass every five seconds (about two requests a second) with at most 50 rows awaiting. Signal:
  the converter's own manifest per platform, an object the converter writes last, read
  with a size-capped `GET`; the keys are the converter's output, not a
  third party's contract. Availability: the results address is the function's own store; when it does
  not answer, rows stay `sent`, nothing is resent, and three hours after the send a row still
  unreadable ends `failed`; `abgen_conversion_verifications_total` counts `unknown` meanwhile. Platforms: the two the converter publishes; a third platform or a moved key
  changes the check with the converter. Falsification: a function dropping every event ends each row
  `failed` after three sends and about three hours; a function that is only slow stays under the
  50-row gate and converts inside the window.
- An `ABGEN_RESULT_CDN` that is reachable but does not name the function's results (a wrong bucket
  or prefix) answers 403 or 404 to every check, so every entity is sent three times and ends
  `failed`. The node has no way to tell it from a function that converts nothing; the symptom is
  many `failed` rows with the function reporting successes ([metrics](../../services/catalyst/docs/metrics/abgen.md)).
- The results address must be a passive store: a GET of a missing manifest must start no work. An
  address that builds on request must not be used, since each check would then start the conversion
  it verifies. This is an operator-side assumption; the node cannot test it.
- A conversion may finish after its window: the resend is then a repeat of an entity the function
  treats as already converted.
