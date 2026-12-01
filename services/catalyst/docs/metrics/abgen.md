# Asset-bundle conversion metrics

While `ABGEN_LAMBDA_FUNCTION` is set, the `abgen-conversion` job hands each entity this node
published to the abgen function (`services/catalyst/src/abgen.rs`, declared in `FAMILIES` there and
composed into the serve registry in `src/serve_lifecycle.rs`). The series are new: no legacy series
measures this. A family is absent from the scrape until its first observation.

| Series | Type and labels | Observed at | Notes |
|---|---|---|---|
| `abgen_conversion_sends_total` | counter `outcome` = `sent`, `retried`, `failed` | `send_due` | One increment for each invocation answered or abandoned: `sent` (Lambda answered 202), `retried` (429, 5xx, a timeout or a transport error with attempts left), `failed` (any other answer, or the attempts spent). A send cut short by shutdown is not counted. |
| `abgen_conversion_open_rows` | gauge | `record_open` | Rows in `ops.abgen_conversion` that are `queued` or `sending`. |
| `abgen_conversion_oldest_open_age_seconds` | gauge, seconds | `record_open` | Seconds since the oldest of those rows was queued; 0 when none is open. |

Only the serve process holding the job's lease reports the gauges, and it sets both to 0 when it
loses the lease. Query them with `max(...)` across serve replicas. A growing
`abgen_conversion_oldest_open_age_seconds` with no `sent` increments means the function is
refusing or unreachable; `last_error` of the oldest open row says why.
