# Replica cache authority and display convergence

- Status: Accepted
- Date: 2026-12-01

## Decision

Use shared SQL for world/player stored-value reads and local blob moderation
checks. A completed write is visible through another replica without waiting for
a local cache expiry or a notification. SQL failure does not permit a retained
stored value or withheld bytes to be served. Content operator denial, Camera
withholding and independently fetched remote denylists remain separate sources.
Root serve attaches authority to the existing Storage instance and pool; Storage
uses two documented read-only SQL edges without an upward crate dependency.
Callers already holding a transaction pass its connection to Storage. Authority
checks have a 5-second total budget and a server statement budget capped at
2 seconds, preserving shorter caller budgets. A passed connection outside a
transaction scopes the setting in one outer transaction on that connection.
Canonical content responses and stored poster hits use one authority statement
and a borrowed read handle bound to their Storage instance and hash. Image
responses include operator pointer denials in that statement. Invalid identifiers
are rejected before SQL; authority errors return noncacheable server errors.
Server cancellation prevents a dropped locked read from retaining a pool slot
for the pool's longer default statement timeout.

Keep public display memos independent of SQL on cache hits. Every serve runs
5-second followers even when fleet jobs or mirrors are disabled. Serialize small
Explorer projection read-and-install operations with startup and manual reload.
Manifest startup failure leaves the document unavailable and permits background
repair. Read a replacement before swapping the held document; clear the previous
document if that read fails or is cancelled. Metadata changes for an unchanged
CID reuse its bytes.

For world index pages, anonymous pick counts, active credit packs and Camera's
retained withholding overlay, use one
revision row in the owning schema. Transition-table triggers cover all SQL writers,
skip empty or unchanged display projections before taking a singleton lock, and
conservatively invalidate on TRUNCATE in the source transaction. A transactional singleton increment orders
concurrent commits and disappears on rollback. Polling these cheap revisions
recovers missed signals and avoids periodic full catalogue scans. Changed page
revisions permit request-driven refill; pack changes reload the active set.
Camera re-reads only touched hashes after local writes and reloads its full
retained overlay after an observed revision change. Tag page fills with their starting revision so an old in-flight read cannot
install a current generation. World-index and pick fills coalesce by key in the existing bounded memo, so an
unrelated key does not wait behind a local refill lock. Release excess retained
entries when concurrent fills complete or are cancelled. Refills have a 5-second
total budget and a server statement budget capped at 2.5 seconds. Retain display
fallback values after refresh failure. Existing catalogue publication and order-book keys remain authoritative
for their own inputs.

## Consequences

Healthy display propagation takes at most one polling interval plus successful
query and refill time. A SQL outage has no finite freshness promise; display
fallback and strict authority have deliberately different availability contracts.
No notification connection, transport dependency or generic cache framework is
required. Owner revision rows serialize writes within their domain and add one
small row update per statement that changes its display projection. Readers add scalar probes, while
strict value/blob reads add SQL work on the request path. Production throughput
and latency must be measured for the deployment workload.

A byte guard decides at its SQL read boundary; it cannot recall responses already
in flight or govern an external public origin's copies. Replicas sharing the
catalogue must also have access to its referenced blobs. Missing local bytes are
unavailable, and do not waive moderation checks. Existing public routes and scoped
storage keys remain unchanged. The accepted storage-cache configuration keys no
longer enable stale world/player values.

Independent pool, rollback, restart, stale-fill, held-connection and migration
checks cover these contracts. `DATABASE.md` specifies the SQL ownership edges,
writer coverage and operational freshness limits.
