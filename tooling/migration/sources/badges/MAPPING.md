# badges → social

Upstream: `processor/src/migrations` at the pinned revision: the badge
catalog (`badge_definitions`, `badge_tiers`, 34 badges and 84 tiers since
migration 1791331200000: 24 single badges with one `root` tier each, 10
tiered badges with 6 tiers each), the presence configuration
(`presence_badges`, migration 1792281600000) and `user_progress` (one row per
wallet and badge: `progress` document, `achieved_tiers`
`[{tier_id, completed_at}]`, epoch-ms `completed_at` and `updated_at`).

| Step | Upstream | Target |
| --- | --- | --- |
| `catalog` | `badge_definitions`, `badge_tiers` | `social.badge_definitions`, `social.badge_tiers` |
| `presence_badge` | `presence_badges` | `social.presence_badges` |
| `user_progress` | `user_progress` | `social.user_badge_progress`, `social.user_achieved_tiers` |

Every step needs the badge catalog schema: `badge_definitions.criteria_steps`,
`published_at`, `archived_at` and `created_at`,
`user_badge_progress.progress`, and `social.presence_badges`. On a schema
without them a step stops on its first non-empty batch (naming what is
missing) instead of importing without them; an empty batch is a no-op.

## Processor cutover

The node's badge processor (`BADGES_PROCESSOR_ENABLED`, off by default) keeps
one cursor per input in `social.badge_cursors`. A cursor it creates itself
starts at its source's head, so activity between the upstream processor's stop
and the enable would never be evaluated. `cutover.sql` seeds all five at the
import boundary instead:

| Cursor | Seeded at |
| --- | --- |
| `deployments` | the last `content.deployments.id` when the upstream processor stopped |
| `client_events` | the last `social.client_events.seq` when the upstream processor stopped |
| `sales:sale_event:matic`, `sales:trade_event:matic`, `sales:nft_event:matic` | the last Polygon block whose sales the upstream processor counted, as fully processed |

dcl.dev rehearses this order before production
([#3118](https://github.com/decentraland/dcl-one/issues/3118)). Throughout,
keep `BADGES_PROCESSOR_ENABLED=false` on every node until step 7.

1. **Before the stop, confirm the sales inputs are current.** The sales job
   reads each Polygon log (`shop.sale_event`, `shop.trade_event`,
   `shop.nft_event`) up to its index's publication: the `sales`,
   `trade_events` and `nft` rows of `shop.chain_cursor` on `matic` with
   `full_history`, `chain_id` 137, no `quarantined_at`, and a `folded_at`
   within the last 30 minutes. It describes a sale from the catalogue: under
   the default posture the collections index owns Polygon
   (`shop.collection_projection.owned_at` set for `matic`; its `collections`
   cursor bound to 137, not quarantined or diverged, with a published fold
   the projection stands at and no pending collections), and the marketplace
   mirrors need not be enabled; otherwise the items mirror must run
   (`MARKETPLACE_MIRRORS_ENABLED`) and have a complete pass on `matic`.
   `cutover.sql` checks the same rule and refuses while it fails. Also
   check that the node's content sync has caught up with the network, so
   deployments the upstream processor already saw are below the captured
   position rather than counted again after it.
2. **Stop the upstream processor** after it drains its queue, and work out
   `LAST_COVERED_BLOCK`, the last Polygon block whose sales it counted (see
   "Finding `LAST_COVERED_BLOCK`" below).
3. **Capture the id positions** on the target immediately:

   ```sh
   psql -X -v ON_ERROR_STOP=1 "$TARGET_DATABASE_URL" \
     -f tooling/migration/sources/badges/cutover_positions.sql
   ```

   It prints `deployments_position` and `client_events_position`. It holds
   new deployments and client events for the moment of the read so that no
   lower id can still commit after it; on a lock timeout, run it again.
   Capturing here rather than at step 5 keeps the activity that arrives
   during the import above the boundary, for the processor to count.
4. **Import the catalogue and user progress** from the stopped upstream
   database, then the badge art:

   ```sh
   python3 tooling/migration/migrate.py run badges
   python3 tooling/migration/migrate.py blobs badges --to "$BADGES_ASSETS_DIR"
   ```

5. **Seed the cursors** with the values from steps 2 and 3, on a target where
   no processor has run since step 2:

   ```sh
   psql -X -v ON_ERROR_STOP=1 \
     -v deployments_position="$DEPLOYMENTS_POSITION" \
     -v client_events_position="$CLIENT_EVENTS_POSITION" \
     -v last_covered_block="$LAST_COVERED_BLOCK" \
     "$TARGET_DATABASE_URL" -f tooling/migration/sources/badges/cutover.sql
   ```

   It writes nothing and names the reason when a sales input is not ready
   (step 1), when the indexes have not published `LAST_COVERED_BLOCK` yet
   (wait and run it again), or when a position is past the node's head (it
   was captured on another database). On success it prints the five cursors.
   A cursor only moves forward. One at its seed keeps its position, so
   running it again with the same values changes nothing. A cursor a
   processor created earlier at an older head moves up to the seed and drops
   its gaps. It also refuses, naming each cursor and its seed, when a cursor
   is already strictly ahead of its seed: a processor ran after step 2, and
   the events between the seed and that cursor were never evaluated. Find
   out why before going on. To discard the seed, follow "Rolling back a
   seed" below. To keep the cursors as they are, run it again with
   `-v allow_ahead=1`: it keeps them, prints a warning and seeds the rest.
6. **Hand over presence.** Visits open at the cutover are not migrated (see
   "Not migrated"), so cut over outside any presence badge's window. In the
   production LiveKit project, point the webhook at the node's
   `/livekit-webhook` (the gateway routes it to
   `/comms-gatekeeper/livekit-webhook`), signed with the API key whose secret
   the gatekeeper holds. Presence badges count only webhooks the node
   receives, and every process with `SOCIAL_WRITES_ENABLED` applies them
   whether or not the processor runs. Check that a signed participant join and leave are answered
   with success.
7. **Enable the processor** on the production primary only:
   `BADGES_PROCESSOR_ENABLED=true` with `SOCIAL_WRITES_ENABLED=true` and
   `FLEET_JOBS_ENABLED=true` (its jobs are leased fleet jobs). Client events
   older than `CLIENT_EVENTS_RETENTION_DAYS` are purged, so enable it well
   within that window of step 3. With `BADGES_EVENT_MAX_AGE_SECS` set, events
   older than it at catch-up pass without effect; leave it at 0 until the
   cursors have caught up.
8. **Verify.** `GET /badges/status` answers with the expected `commitHash`
   (the node is up on the build; it says nothing of the processor). The
   primary logs `badge processor up` and no `no badges-sales job` warning.
   `badges_processor_cursor_lag` is published for all five sources and falls
   towards zero (ids behind the head; for the sales logs, blocks behind the
   published block, which can stay above zero between sales), and
   `social.badge_cursors.updated_at` advances. A sale, deployment or client
   event after the boundary shows in its wallet's progress
   (`GET /badges/users/<address>/badges`, or `social.user_badge_progress`).

### Finding `LAST_COVERED_BLOCK`

Upstream's processor counts a purchase for `emotionista` (emotes) and
`fashionista` (wearables) from an `ITEM_SOLD` event in its queue. It appends
`{transactionHash, saleAt}` to the buyer's `transactions_emotes_purchase` or
`transactions_wearable_purchase` list in `user_progress.progress`
(`processor/src/logic/badges/emotionista.ts` and `fashionista.ts` at the
pinned revision). The events come from events-notifier's `item-sold` producer
(`src/adapters/producers/item-sold.ts` at `decentraland/events-notifier@1550a6e8`).
It reads the collections subgraph's `sales` in id order and sets the event's
key to the sale's `txHash` and its timestamp to the sale's block time in
milliseconds. The node's sales job deduplicates on the same lists
(`evaluators::buyer`, by transaction hash).

1. **Check that the queue was empty when the processor stopped.** Nothing in
   these repositories shows which queue feeds production or whether it
   drained; the operator checks it in the queue's console. Events left in it
   were never counted, so if it was not empty, take the sale time from step 3
   instead of step 2, or the earlier of the two.
2. **Find the newest counted purchase**, on the stopped upstream database
   (`BADGES_DATABASE_URL`):

   ```sql
   SELECT e->>'transactionHash' AS tx_hash, (e->>'saleAt')::bigint AS sale_at_ms
   FROM user_progress p
   CROSS JOIN LATERAL jsonb_array_elements(
       coalesce(p.progress->'transactions_emotes_purchase', '[]')
       || coalesce(p.progress->'transactions_wearable_purchase', '[]')) e
   WHERE p.badge_id IN ('emotionista', 'fashionista')
   ORDER BY sale_at_ms DESC LIMIT 1;
   ```

   This can only err early, which is safe. A buyer who has completed a badge
   is not recorded again. Entries written by the backfill route also carry a
   `saleAt`, so step 3 cross-checks this value.
3. **Cross-check against events-notifier.** On its database, read
   `SELECT last_successful_run_at FROM cursors WHERE id = 'item-sold'`.
   A value below 10^12 is a sale id of the collections subgraph: look up
   that sale's `timestamp` (Unix seconds) and `txHash` in the subgraph. A
   larger value is epoch milliseconds. If events-notifier kept producing
   after the processor stopped, this point is later than what the processor
   counted. Take the earlier of steps 2 and 3, and record both.
4. **Map it to a block** on the target, whose indexes are current (step 1 of
   the runbook):

   ```sql
   SELECT block_number, block_time FROM (
       SELECT block_number, block_time, tx_hash FROM shop.sale_event WHERE network = 'matic'
       UNION ALL SELECT block_number, block_time, tx_hash FROM shop.trade_event WHERE network = 'matic'
       UNION ALL SELECT block_number, block_time, tx_hash FROM shop.nft_event WHERE network = 'matic'
   ) e WHERE e.tx_hash = lower(:'tx_hash');
   ```

   Check that `block_time * 1000` equals `sale_at_ms` (`block_time` is in Unix
   seconds). If the transaction is not found, take the last block at or
   before the time instead: the greatest `block_number` over the same three
   tables with `block_time <= sale_at_ms / 1000`.
5. **Subtract the margin.** `LAST_COVERED_BLOCK` is that block minus 1800
   (about one hour of Polygon blocks). Seeding early is safe: a purchase
   counted on both sides is counted once, because the imported progress
   keeps its transaction hash. Seeding late loses the skipped sales for
   good. So the margin is wide enough to cover sales later in the same
   block, which the seed counts as processed, events the queue delivered
   out of order around the stop, events-notifier's lag behind the chain,
   and a queue that had not drained when the processor stopped, which no
   repository shows. The one exception is a legacy marketplace order
   indexed without a transaction hash. The node keys it by its chain position
   (`nft_event:matic:<block>:<log index>`), so it would be counted again.
   Count those rows:

   ```sql
   SELECT count(*) FROM shop.nft_event
   WHERE network = 'matic' AND kind = 'order_successful' AND tx_hash IS NULL
     AND block_number > :'last_covered_block';
   ```

   Zero means the margin double-counts nothing. Otherwise, review those
   rows before seeding: each could be counted twice, giving its buyer one
   extra step. The operator may narrow the margin. Record the count with
   the cutover; the dcl.dev rehearsal (#3118) records it too.

Record the transaction hash, the sale time, the events-notifier cursor and
the resulting block with the cutover. dcl.dev rehearses this recipe (#3118).

### Rolling back a seed

Cursors only move forward and a cursor ahead of its seed is refused, so a
wrong seed cannot be fixed by running `cutover.sql` again with the corrected
values.

- **Before step 7**, with `BADGES_PROCESSOR_ENABLED=false` on every node,
  delete the five cursors, then seed again from step 5:

  ```sql
  DELETE FROM social.badge_cursors
  WHERE source IN ('deployments', 'client_events', 'sales:sale_event:matic',
                   'sales:trade_event:matic', 'sales:nft_event:matic');
  ```

  Their gaps in `social.badge_cursor_gaps` go with them (the foreign key
  cascades). Delete only while no processor runs. A processor that finds a
  cursor missing creates it at its source's head, which loses everything
  between the boundary and that head.
- **After step 7**, the cursors hold what the processor has already applied
  to progress. Set `BADGES_PROCESSOR_ENABLED=false` on the primary, restart
  it, and check that `social.badge_cursors.updated_at` has stopped moving
  before touching anything.
  - A sales cursor can be deleted and seeded again at an earlier block:
    purchases deduplicate by transaction hash, except the legacy orders
    above.
  - Do not move the `deployments` or `client_events` cursor back. Not every
    evaluator keeps state that would stop it counting an event twice.
  - Activity the seed skipped (a seed that was too late) is not replayed. A
    wallet's missing purchases can be merged with
    `POST /badges/{id}/backfill` (`emotesBought`, `wearablesBought`).
  - A badge wrongly earned is revoked through the admin routes.

## Catalog mapping

Upstream's catalog becomes the node's; the node reads its catalog from these
tables, so every imported badge is served with no code change.

- A badge whose definition or tiers were edited on the node after the last
  import is kept and reported: the load records a fingerprint of what it
  wrote per badge in `dcl_migration.badge_catalog_loaded` and skips a badge
  that no longer matches it. A badge with no record (seed rows, first
  import) takes upstream's content.

- Ids are upstream's, for badges and tiers alike, so `user_progress` and the
  earned tiers match them directly.
- Every badge is imported, published or not, archived or not, with
  `published_at`, `archived_at` and `created_at` (UTC). Hiding unpublished
  and archived badges from players who have not earned them is the node's
  read rule, as upstream's; their earners keep them.
- A badge whose single tier sits in upstream's `root` slot is a single badge
  (`is_tier = false`, no tier rows): the root tier's `steps` becomes
  `criteria_steps` (e.g. `open_for_business` 2), so the node serves
  upstream's target. Tiered badges keep their tiers (`ordinal = position - 1`,
  `criteria_steps = steps`) and have `criteria_steps` NULL.
- `assets` holds upstream's texture paths relative to its `CDN_HOST`, laid
  out as upstream builds them (`common/src/utils/legacy-assets.ts`): a
  single badge's at `<badge>/2d/normal.png` and
  `<badge>/3d/{normal,hrm,basecolor}.png`, each tier's at
  `<badge>/<tier slot>/...`. The node resolves them against its public asset
  base: `BADGES_PUBLIC_ASSET_BASE_URL` when set, else its own
  `/badges/assets` while `BADGES_ASSETS_DIR` is set, else upstream's
  production `CDN_HOST` (`https://assets-cdn.decentraland.org`, so the URLs
  are upstream's). A tiered badge has no art of its own
  (upstream's bucket holds none): its `assets` is `{}`, and the art served
  for it is its current tier's, or its first tier's when none is earned.
  `migrate.py blobs badges` mirrors every texture these paths name into the
  node's `BADGES_ASSETS_DIR`; run it before setting that directory on the
  node, which then links the textures from there.
- Upstream's content replaces the seed's for the same ids (`emotionista`,
  `open_for_business`), tiers included: the seed's other tiers of an imported
  badge are deleted, and so is a tier row whose position moved (it is
  re-inserted with upstream's, so no two tiers of a badge share an ordinal).
- The seed's placeholders for badges upstream names differently
  (`decentraland_citizen` = `dclcitizen`, `walkabout` =
  `walkabout_wanderer`) are deleted once upstream's are in, unless a player
  holds them on the node (reported).
- Not carried: `has_3d` (true for every upstream badge, and upstream rejects
  false), `updated_at`, the root tier's name and description (copies of the
  badge's).

## Presence configuration

`presence_badges` is catalog configuration (where, inside which UTC window,
visit or minimum stay), copied verbatim with upstream's column names and
types for the node's presence consumer.

Upstream's catalog reader refuses a configuration it cannot serve, and so
does the import, with a notice per badge:

- on a badge with an observer, a tiered handler or an import of its own
  (upstream fails to start): the configuration is skipped, the badge is
  imported as usual for its own evaluator;
- on a badge that is not a single badge whose root tier asks for the
  configuration's steps (`required_seconds` of a `stay`, 1 for a `visit`;
  upstream leaves the badge out of its catalog): the configuration is
  skipped and the catalog step imports the badge unpublished.

## Columns

- `progress`: upstream's document verbatim: `steps` plus each evaluator's
  dedupe and resume state (`profiles_visited`, `scenes_titles_visited`,
  purchase tx hashes, `last_used_emote_timestamp`, the `open_for_business`
  sub-goal flags, presence `intervals`, ...).
- `steps_done`: `progress.steps` (clamped to `integer`) for every badge,
  single badges included (a partial `open_for_business` keeps its 1 of 2). A
  completed row without a numeric `steps` counts as its target.
- `completed_at`: upstream `completed_at` (all tiers done, or the single badge).
- `last_completed_tier_id`: the highest-ordinal imported tier.
- `user_achieved_tiers.completed_at`: the tier's own `completed_at`, else the
  badge's, else `updated_at`. Single badges have no tier rows.
- Skipped with a notice: rows whose address is not a `0x` wallet (counted),
  rows of badges not in the catalog (counted), and achieved tiers not in the
  catalog (listed by badge and tier id with their row counts).
- `granted_by`/`granted_at`: NULL (event-consumer writes). Rows the console
  granted on the node keep their provenance.

## Merges

Upstream writes lowercase addresses but does not enforce it, so rows of one
wallet under two spellings are merged, never dropped:

- `steps_done`: the most steps;
- `completed_at` and each tier's `completed_at`: the earliest;
- achieved tiers: the union; `last_completed_tier_id` the highest ordinal;
- `progress`: the document of the spelling with the most steps (then the
  latest `updated_at`, then the lowest address as written), each of its
  top-level arrays replaced by the distinct union of that key's arrays
  across the spellings (in jsonb order);
- `updated_at`: the latest.

Wallet spellings are grouped before pagination and watermark filtering, so
batch boundaries and incremental imports retain the complete source state.
The watermark is the latest update across all spellings.

Stored progress also participates in the merge: arrays are unioned, missing
fields are retained, and conflicting scalar fields come from the document
with the greater counter (then the newer timestamp; the source wins ties).
The document's `steps` follows the maximum `steps_done`, preserving node-side
grants and evaluator progress.

After upgrading from an import that paged individual wallet spellings, run
`run badges --step user_progress --restart` to rebuild complete documents
and replace its old checkpoint.

## Not migrated

- `presence_visits`, `presence_applied_events`, `presence_pending_leaves`,
  `presence_absence_facts`: in-flight visit tracking and event dedupe of the
  upstream presence consumer. Open visits at cutover are lost: cut over
  outside any presence window.
- `pgmigrations`.

## Left to the node

- `badge_admin_audit`: upstream keeps no grant log.

## Watermark and deletes

`user_progress` walks on `updated_at`, which every progress write moves:
import it in full, then `--since last` until cutover. `catalog` and
`presence_badge` have no watermark and re-scan in full on every run.
Deletes are not replicated: a `user_progress` row upstream deletes (its
dev-only reset), a badge or tier removed from the catalog, or a deleted
`presence_badges` row stays on the node. Upstream retires a badge by setting
`archived_at`, which the catalog step does carry.
