# Asset-bundle conversion metrics

While `ABGEN_LAMBDA_FUNCTION` is set, the `abgen-conversion` job hands each scene, wearable and
emote this node published, and each scene of a world it hosts, to the abgen function dedicated to its direct invocations (`services/catalyst/src/abgen.rs`, declared in `FAMILIES` there and
composed into the serve registry in `src/serve_lifecycle.rs`). The series are new: no legacy series
measures this. A family is absent from the scrape until its first observation.

| Series | Type and labels | Observed at | Notes |
|---|---|---|---|
| `abgen_conversion_sends_total` | counter `outcome` = `sent`, `retried`, `blocked`, `failed`, `skipped` | `send_due` | One increment for each invocation answered and for each entity held back: `sent` (Lambda answered 202), `retried` (408, 429, 5xx, a connection that could not be made, a timeout or a connection that broke after it was made: the function or the network failed, so the row stays queued and sending pauses; the attempt is uncounted except for a timeout or a broken connection, whose request may have reached the function), `blocked` (any 4xx other than 408 and 429, or no credentials: the request is the same for every entity, so the row stays queued with its attempt uncounted and sending pauses), `failed` (a status that is no success, 4xx or 5xx, such as an unexpected 200 or a redirect, or a claim past the attempt bound that never recorded its outcome), `skipped` (held back with no invocation: the entity id or a pointer is on the content denylist, the entity is no longer active, or its world is blocked by an operator or on the name deny list; the row ends `skipped`, not `failed`). A stale outcome that the claim fence discarded is not counted. |
| `abgen_conversion_verifications_total` | counter `outcome` = `converted`, `resent`, `failed`, `unknown` | `Worker::verify_due` | One increment for each check of a `sent` row that changed it or that the CDN could not answer: `converted` (both platforms' manifests found, row ends `converted`), `resent` (none an hour after the send, or a failure manifest newer than the send that no earlier send can still be running behind; row queued for another send), `failed` (none after the last of three sends, a failure manifest newer than the last send, or a result unreadable three hours after the send; row ends `failed`), `unknown` (a CDN error, another status or an unreadable manifest; nothing is counted against the row). A check that found no result inside the window is not counted. A stale write that the `sends` fence discarded is not counted. |
| `abgen_conversion_awaiting_rows` | gauge | `record_open` | Rows in `ops.abgen_conversion` that are `sent`: accepted by the function, result not yet found on the CDN. |
| `abgen_conversion_open_rows` | gauge | `record_open` | Rows in `ops.abgen_conversion` that are `queued` or `sending`. |
| `abgen_conversion_oldest_open_age_seconds` | gauge, seconds | `record_open` | Seconds since the oldest of those rows was queued, or queued again for a resend or an operator requeue (`queued_at`); 0 when none is open. |
| `abgen_conversion_failed_rows` | gauge | `record_open` | Rows in `ops.abgen_conversion` that are `failed`. |

Only the serve process holding the job's lease reports the gauges, and it sets all four to 0 when
it loses the lease. Query them with `max(...)` across serve replicas. A growing
`abgen_conversion_oldest_open_age_seconds` means the function is unreachable, throttling or
refusing the node's identity (a retried or blocked send keeps its row open and pauses sending, the pause doubling to ten minutes); `last_error` of the oldest open
row says which. Failed rows are entities whose send got an unexpected answer, that spent their
claim attempts without a recorded outcome or that had no result after three sends; `last_error` says which. A sustained
`abgen_conversion_awaiting_rows` at 50 stops sends (10 rows of one owner stop that owner's sends alone, 30 wearables and emotes stop item sends alone) until results appear: the function is slow, at
its concurrency cap or dropping events. A rate of `unknown` verifications means the CDN does not
answer. Many rows failing with "no result appeared after 3 sends" while the function reports successes
mean `ABGEN_RESULT_CDN` does not name the function's results (a wrong bucket or prefix answers 403 or
404 to every check). A few rows failing that way, wearables or emotes above all, can be entities a
content server on the function's owner list also holds: the function refuses those without a
manifest, and the row fails unless that server's pipeline publishes the result. Alert on `max(abgen_conversion_failed_rows) > 0` and on a growing awaiting gauge.

`GET /abgen-conversion/status` reports `enabled`, `open`, `oldestOpenAgeSeconds`,
`awaitingVerification` and `failed` as JSON counts, read from the table on any replica, for a check
outside the node that has no access to these series.

The send gap (one send a second at most) paces invocations, not running conversions: how many
conversions run at once is the dedicated function's reserved concurrency, and above it Lambda holds
the asynchronous events and retries them. A backlog in the function shows as awaiting rows, at most
50. `skipped` rows are neither open nor failed; they are not alerting signals.
