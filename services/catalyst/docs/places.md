# Places and worlds: like rates, moderation and ingestion notices, place ids, browser origins

The places routes answer the old places service (`decentraland/places@e660fbc2`) for the Explorer and its website; `tests/fixtures/explore_parity/README.md` describes the fixtures that pin them. This page covers what a node operator configures or runs for them.

## Like rates

A place or world carries `likes`, `dislikes`, `like_rate` and `like_score` (the Wilson lower bound over the voters whose activity reaches 100). The mirror brings the old places service's aggregates, not its voters. A vote on this node is a fact in `explore.user_likes` with the wallet's voting power at vote time (asked of the Snapshot score API `SNAPSHOT_SCORE_URL` names; unset, every vote carries 0 and none qualifies), and the served rate is computed over the old service's qualified votes reconstructed from the mirrored aggregates plus this node's; it is stored on `explore.place_interaction_counts` once a local vote qualifies. In that reconstruction a wallet that voted there and here counts twice.

The old places service's own vote rows are the ground truth. Export them from the old places database and import them once:

```sh
psql "$OLD_PLACES_DATABASE_URL" -Atc "COPY (SELECT row_to_json(l) FROM user_likes l) TO STDOUT" > user_likes.jsonl
catalyst explore import-likes --database-url "$DATABASE_URL" --file user_likes.jsonl
```

Each row becomes a fact marked as imported in its `source` column, with its voting power at vote time (an export names the entity `entity_id` or `place_id`; both are read). A wallet that already voted here keeps its local fact, so nobody counts twice, and a later local vote replaces the imported one. Each entity is settled and recounted in its own transaction: a vote on a settled entity waits for that entity alone, and a stopped import keeps what it settled. A malformed line imports nothing and names itself. The import settles an entity once; a fresher export adds nothing to a settled entity, so export the rows after the old service stops taking votes. An entity the import covered takes its likes, dislikes, like rate and like score from the fact table alone, even after its imported voters withdraw; the mirrored totals, which count the same voters, stay out of its answer. The command prints the outcome as JSON (`read`, `imported`, `kept_local`, `settled`, `entities`); a later import leaves an entity it already covered alone, so importing the same export again changes nothing and a vote a wallet withdrew here stays withdrawn. Run the import before the likes routes of this node take votes: until the import covers an entity, a vote by a wallet the export already counts adds to the mirrored totals, a vote that wallet withdrew here returns with the export, and a vote re-cast with its exported value keeps the fresh voting power where the old service kept the stored one.

## Moderation notices

A disable or a rating upgrade posts a Slack-compatible notice to `PLACES_MODERATION_WEBHOOK`; the events notices post to `SLACK_WEBHOOK` ([events](events.md)). Both are captured in the writing transaction as rows of one outbox, `explore.moderation_hooks` (`channel` is `events`, `places` or `places_ingestion`), and posted by the `moderation-hook` job every minute: six attempts with exponential backoff, rows kept thirty days, nothing posted before the node's first capture. Both need `OPS_WRITES_ENABLED`. While the database has the table `explore.event_moderation_hooks`, every pass of the job first moves its pending rows into the outbox ([events](events.md)).

## Place ids

A place takes its id from the deployment that creates it and keeps it while each redeployment is the same place ([decision](../../../docs/adr/2026-12-02-place-ids-from-the-creating-deployment.md)). A Genesis redeployment is the same place when it replaces a scene on its base parcel, or one with its exact footprint under a moved base; a world scene when its footprint overlaps exactly one active scene of its world. A new Genesis place is the UUIDv5 (URL namespace) of its entity id, a new world scene place that of `<lowercase world name>:<entity id>`. The old places service derives the same ids, so the two agree on a place created after both run this rule.

Ids that exist are kept: a mirrored or imported place keeps the id the old places service gave it, and a row this node keyed by its base parcel keeps that id until a different place replaces it. A link under a base-parcel id resolves to the place standing on that parcel. A node derives an id only for a place it sees created, so a place that exists in the old service keeps its id here only through the mirror or an import. A derived scene does not take over a mirrored or imported row: a node that derives beside the mirror still lists its own scenes next to the mirrored ones when their ids differ, and turning the mirror off needs that adoption step first.

## Ingestion notices

`PLACES_INGESTION_WEBHOOK` (or `PLACES_INGESTION_WEBHOOK_FILE`) names a Slack-compatible webhook for what the `places-derive` job does to the catalogue it derives from this node's scenes and local worlds. Unset, the default, the job queues nothing and nothing is posted. Set, the job queues its notices on the `places_ingestion` channel of `explore.moderation_hooks` in the transaction that writes the change, and the `moderation-hook` job posts them, also on a node without `OPS_WRITES_ENABLED` (the moderation channels still need it). Set it on every replica that can hold the `places-derive` or `moderation-hook` lease. A notice is posted only within 24 hours of being queued: rows still undelivered when the webhook is unset are posted if it is set again within that time, and never after. Slack refuses a message whose thumbnail it cannot fetch; such a message is sent again without the image.

The notices:

- `:tada: New place added` (or `world`): a derived row that did not exist, with its What's On link (`PLACES_BASE_URL` with path `/whats-on`), title, description, id, the entity on the content server and the thumbnail.
- `:white_check_mark: Place updated` (or `World`): a derived row now built from another entity, a redeployment. The same body.
- `:x: N places overwritten in: <parcels>`: the derived places a pass removed because a new or updated place of the same pass covers one of their parcels, one notice per pass. A place removed with nothing in its parcels (an undeployment, an unpublish) has no notice.
- `:exclamation: There was an error`, once per entity:
  - a scene whose stored `scene.json` cannot be read (a storage fault). The place keeps its last state and the read is retried every pass; more than 20 in one pass is one notice per hour while it lasts;
  - a scene whose stored `scene.json` is not a JSON object or exceeds 2 MiB. The place is derived from the deployment's metadata alone;
  - a scene deployment whose metadata names no scene or no base parcel, from which no place is derived.

  The last two notify only for deployments signed in the last 24 hours, so enabling the webhook, or syncing old content, does not report every malformed scene the node already holds; at most 20 are queued per pass, the rest on the next passes. Also: three failed full passes in a row.

Not notified: a `scene.json` that is withheld or missing from storage (it may become readable without a redeployment), and local worlds, whose listing is derived in SQL and never rejects a world scene.

The job tells these apart by the entity each derived row records (`raw.entity_id`, written whether the webhook is set or not), so a pass that changes nothing queues nothing, and a row written before that key existed takes it without a notice. Each notice carries a key naming its change (`dedupe_key`, unique per channel while the row is kept), so seeing the same change again queues nothing. One place or world posts at most one new and one updated notice per hour: a world redeployed in a loop posts its first change of each hour, not every redeployment. A pass, a fresh node's first included, queues at most 20 new and updated notices; the rest are counted in one summary. Rows the places mirror writes never notify.

## Content ratings

`PUT /api/places/{id}/rating` and `PUT /api/worlds/{id}/rating` take the old places service's rating codes. The stored code `RP`, which its PUT schema refuses, is accepted as well as `PR`; the code is answered verbatim. A disabled genesis place takes no rating or highlight, as the old service's update matched no such row; the rating audit row is written either way, and the route echoes the sent code as the old one did.

## Browser origins

The `/api` routes answer CORS for the old services' origin lists (decentraland.org and its subdomains, the places and events sites, local development ports). `EXPLORE_CORS_ORIGINS` appends patterns to every list: comma-separated regular expressions matched against the `Origin` header, for example `^https://explore\.example\.org$`. Each entry is a Rust regular expression anchored with `^` and `$`; `\d` means ASCII digits, and lookaheads and backreferences are not accepted. An entry without both anchors, or one that does not compile, refuses to start.

## Dates

Place and world records carry their dates as node's `Date#toJSON` writes them (`2026-01-01T00:00:00.000Z`), like the old service.

## Stored read columns

Both catalogue legs (`explore.place`, `explore.place_world_local`) store the guarded reads of the raw document that the lists order, filter and project: `like_score_num`, `like_rate_num`, `ranking_num`, `skybox_time_num`, `user_count_num`, `user_visits_num`, `settings_version_num`, `created_at_ts`, `updated_at_ts`, `disabled_at_ts` and the `textsearch` vector. They are generated columns, so the mirror and the local writers do not write them; a row pays the parse once at write time and a page comes from an index (`place_like_score_*_idx`, `place_textsearch_gin`, `place_owner_idx` and their local-leg twins) instead of parsing every row. the hash-named `utc_timestamp` function holds the date guard; `query.rs` pins every expression against the schema. A canonical world scene, which is not a table row, computes the same columns in its SELECT (`typed_columns_sql`). A list sorts, counts and cuts its keys in a `page` CTE and reads the columns of the page alone; the `like_score` order sorts each leg on the score the row answers, the recount's over the mirrored one, reading the sort keys from the leg's partial index.
