# Places and worlds: like rates, visits, moderation and ingestion notices, browser origins, the world manifest

The places routes answer the old places service (`decentraland/places@e660fbc2`) for the Explorer and its website; `tests/fixtures/explore_parity/README.md` describes the fixtures that pin them. This page covers what a node operator configures or runs for them.

## Places derived from scene deployments

A Genesis City place this node derives from scene deployments serves the `owner` and `creator_address` its scene names, as the scene writes them: `owner` is the scene's `metadata.owner`, and `creator_address` is the creator the scene's `scene.json` names, else the entity metadata's `creator`. Where the scene names none (a missing, empty or blank value, or one longer than 256 bytes), the place serves the address that signed the deployment, lowercased; a deployment with no signer on record serves null. The 256-byte cap is a margin, not the limit: both values reach btree indexes whose entries cannot exceed about 2.7 KB, and one row over that fails its whole page and with it the derive pass. An address is 42 bytes and a name far shorter than 256, and the margin leaves room for lowercasing to grow a multibyte value. What a scene names is unauthenticated: any deployer can name any wallet. The derive pass recomputes both for every derived place on each pass, reading a `scene.json` again only when the deployment or its hash changed ([decision](../../../docs/adr/2026-12-04-place-served-and-signed-identities.md)).

The derived document also records the address that signed the deployment, lowercased, as `deployer`, and what the scene names as `metadata_owner` and `metadata_creator`, null where it names none (an overlong value is not kept), so a reader can tell a named value from the signer standing in for it. No route serves the `deployer` key and no filter reads it. It is the only identity with authority over a derived place: a new place inherits the curation (highlight, ranking, ranking exclusion) of the one curated place it overlaps only when the same deployer deployed both, whatever creator either scene names, and the removal feed records the deployer of a removed derived place, never the owner its scene names. A Genesis City removal notice goes to the base parcel's LAND owner and permission holders and to the place's admins, not to either value. The derive pass is the only writer of `deployer`: the places mirror drops the key from an upstream document.

The served values differ from the old service's where a scene names none: the old service serves null there, as `owner` or as `creator_address`, and this node serves the signer. Every row serves `owner` as its document's `owner`, else its `creator_address`, lowercased; a derived place's document holds an owner unless its deployment has no signer on record. The `owner` filter and the text search read the same value, so they find a derived place under its signer when its scene names no owner.

The content check of the `/api/destinations` feed asks that somebody stands behind a Genesis City place: a non-empty `owner` in its document, or a contact name other than the SDK template's `sdk`. A derived place's document holds the owner its scene names, else its signer, so every derived place with a signer on record passes this part of the check. The old service leaves out a place whose scene names neither an owner nor such a contact; this node lists it. A derived place with no signer on record is listed only for such a contact name. A lookup (`positions`, `search`, `owner`, `creator_address`, ids, `only_highlighted`) answers a place the feed leaves out. The old service also stores no contact name for the scene template's `author-name`; this node keeps that name.

The `creator_address` filter of `/api/places`, `/api/map/places` and `/api/destinations` matches, case-insensitively, any of three values: the row's `creator_address` column, `metadata_creator`, and the document's own `creator_address`. On a derived place the column and the document's `creator_address` are the creator its scene names, else its signer, and `metadata_creator` is the named creator alone: the filter finds a derived place under the creator its scene names, and under its signer only when the scene names none. On a mirrored place the column holds the old service's `owner` when it has one, else its `creator_address`, so the filter matches both the owner and the creator. Three indexes, `place_creator_idx`, `place_metadata_creator_idx` and `place_raw_creator_idx`, serve the filter.

`GET /api/places` also reads `only_served_creator`, a parameter of this node's own. As `true` beside `creator_address`, it narrows the filter to the column alone, so every row answered serves that wallet as its `creator_address`, and the page and `total` count nothing else; any other value, or the flag without `creator_address`, changes nothing. It reads `place_creator_idx` only. The tip screen in `apps/sites` (`fetchCreatorPlace`) asks with it, so a mirrored document's own creator never selects the place it shows. The flag does not tell a place a wallet deployed from one whose scene names that wallet: a deployer who names a wallet as creator makes their place a candidate for that wallet's tip screen, which shows a place only when exactly one is answered, so a second place naming the wallet leaves the screen without one. The screen applies the same comparison to the rows it receives, which covers a node that does not read the parameter.

## Rebuilding on demand

The `places-derive` job rebuilds every derived row on each full pass, every `PLACES_DERIVE_INTERVAL_SECS` (300 s by default), and rewrites the listing of a world this node publishes within about two seconds of a committed edit to that world. An operator who needs either sooner asks through the operator console (`/admin`): the routes below take the console session, need `OPS_WRITES_ENABLED` for the two requests, answer the console envelope `{ok, status, body}`, and record each request in the audit log under the signed-in wallet.

| Route | What it does |
| --- | --- |
| `POST /admin/api/places/rebuild` | Asks for a full pass now, or once the gap below has passed, or after the job's own retry when its last pass failed: the same pass the interval runs, over the same scope, with the same prune. Answers `requestedGeneration`, `completedGeneration`, `pending`, `leaseHeld`. |
| `GET /admin/api/places/rebuild` | Reads the request state: `requestedGeneration`, `completedGeneration`, `requestedAt`, `completedAt`, `pending`, `queuedWorlds`, the worlds whose listing still waits for its refresh, and `leaseHeld`. Open with writes off. |
| `POST /admin/api/places/rebuild-world` | Body `{"world_name": "name.dcl.eth"}` with `Content-Type: application/json`. Queues that one world for the refresh a committed edit to it asks for. |

`leaseHeld` says whether a process holds the `places-derive` lease at the moment of the read, from PostgreSQL's lock view: `true`, `false`, or `null` when the answering process takes no leases (`JOB_LEASES_ENABLED=false`) or the read failed. It is an observation, not a promise that the pass will run. The requested and completed generations also appear in `/admin/api/jobs` as `placeRebuildIntent`, and on the console's jobs page.

Any process of the node accepts a request, unless no process runs the job (below); the one that holds the `places-derive` lease runs it, and looks for a request every two seconds. The answer to a request means it is recorded, not that the pass ran. The pass is complete when the status read shows `pending: false` and a `completedGeneration` at or past the `requestedGeneration` the request answered. Each request raises the generation by one, and a pass acknowledges the generation it read before it started, so:

- a request made while a pass is running is not covered by that pass and gets the next one;
- several requests waiting together are answered by one pass;
- a requested pass starts no sooner than `PLACES_DERIVE_INTERVAL_SECS` or 60 s, whichever is shorter, after the previous full pass ended, whether that pass succeeded or not. A request made inside that gap waits for its end, so asking in a loop does not keep passes running back to back;
- a failed pass leaves the request pending, and no request brings a pass forward after a failure. The job retries on its failure backoff, which starts at the interval and grows to an hour, and the retry answers every request waiting then, the ones made during the backoff included: asking again does not rerun a failing pass. The same holds after a pass that succeeded but could not record its acknowledgement: the requests wait for the next interval pass. Requests bring passes forward again, after the gap, once a pass succeeds and acknowledges. The wait is the leaseholder's own memory, so a process that takes the lease runs a pending request with its first pass.
- the request row does not record a failure. While a request waits for one, the status read shows `pending: true`, and `/admin/api/jobs` shows the `places-derive` job's last error and, until the job reports other progress, the line `rebuild request N waits for the next scheduled pass after a failure`.
- a world refresh that is due runs before the job looks for a request, so a batch of queued worlds is refreshed between two requested passes.
- a pass whose points-of-interest sync fails still counts as complete: the catalogue was rebuilt, and the job reports the sync's error.

Both requests are refused with 503 `place-derive-not-running`, and nothing is queued or audited, when no process holds the `places-derive` lease and the answering process does not run the job itself (it has `FLEET_JOBS_ENABLED` off): no process would answer the request. This happens during a deploy too, between the leaseholder stopping and the next process taking the lease, which a waiting process does within about one lease poll (`JOB_LEASE_POLL_MS`, 15 s by default): retry in a few seconds. A process that waits for the lease, or a lease that cannot be read, refuses nothing. A request still stays pending while the leaseholder runs an older version, or when the leaseholder stops before it ran the pass.

A body the world route cannot read answers the envelope too, after the writes check: `invalid-body` with 400 for malformed JSON, 422 for a `world_name` that is not a string, and 415 without `Content-Type: application/json`. With writes off both answer 503 `writes-disabled`.

The world route covers the worlds this node publishes: a world deployed to this node, whose row this node holds itself. The refresh rewrites its listing from the world's settings and its newest scene here, or removes the listing when the world is blocked or has no scene here. `queuedWorlds` returns to its previous value once the refresh ran. The route does not rebuild other worlds and says so:

| Answer | Meaning |
| --- | --- |
| 200, `rebuild: "queued"` | The world is queued. |
| 404, `world-not-found` | This node holds no world of that name. Nothing is queued. |
| 409, `world-not-published-here` | This node mirrors the world from `mirrorSource`. Its listing, when it has one, is a row the places mirror writes on its own passes. Nothing is queued. |
| 400, `invalid-world-name` | The name is empty after trimming, contains inner whitespace, a slash or a control character, or is longer than 255 bytes once lowercased. |

A full pass also reconciles every world this node publishes, so it covers a world whose listing should have been removed.

## Player counts

Genesis City cards and the most-active sort use the player count recorded for each hot scene’s base parcel. World cards use the recorded world population. Both come from the latest presence snapshot, collected every five minutes by default and cached by Places for 30 seconds. The optional connected-wallet list comes from the scene or world room. The catalogue’s `as_of` marks the catalogue mirror’s last pass.

## Like rates

A place or world carries `likes`, `dislikes`, `like_rate` and `like_score` (the Wilson lower bound over the voters whose activity reaches 100). The mirror brings the old places service's aggregates, not its voters. A vote on this node is a fact in `explore.user_likes` with the wallet's voting power at vote time (asked of the Snapshot score API `SNAPSHOT_SCORE_URL` names: `NODE_POSTURE=mirror` sets `https://score.snapshot.org/`, island, journey and a node with no posture leave it empty; empty, every vote carries 0 and none qualifies: with user writes on, `catalyst serve` on a mirror refuses to start and any other node logs a startup warning), and the served rate is computed over the old service's qualified votes reconstructed from the mirrored aggregates plus this node's; it is stored on `explore.place_interaction_counts` once a local vote qualifies. In that reconstruction a wallet that voted there and here counts twice.

Only a node with `DATA_WRITES_ENABLED` records local votes: without it every favorite and like write answers the writes-disabled error before Snapshot is asked. The mirror posture leaves `DATA_WRITES_ENABLED` off by default, so a stock mirror serves the mirrored aggregates and asks Snapshot for nothing; its `SNAPSHOT_SCORE_URL` default takes effect once the operator turns user writes on. A mirror started with `DATA_WRITES_ENABLED=true` and `SNAPSHOT_SCORE_URL` set empty is refused at startup, since every local vote would be stored unweighted: unset the variable to ask the default, or name another score API that answers. A placeholder URL passes the check, but a score request that fails stores the vote with 0 voting power, so it brings back unweighted votes. Turning `DATA_WRITES_ENABLED` off also starts the node, at a cost: it is the node's whole data-plane write switch, so besides favorites and likes it closes RSVPs, signed trades and rentals, among others. `catalyst serve --help` lists everything it gates under `DATA_WRITES_ENABLED` (its source is the switch's comment in [`config/src/node.rs`](../config/src/node.rs)). `catalyst index` records no vote and starts either way.

The old places service's own vote rows are the ground truth. Export them from the old places database and import them once:

```sh
psql "$OLD_PLACES_DATABASE_URL" -Atc "COPY (SELECT row_to_json(l) FROM user_likes l) TO STDOUT" > user_likes.jsonl
catalyst explore import-likes --database-url "$DATABASE_URL" --file user_likes.jsonl
```

Each row becomes a fact marked as imported in its `source` column, with its voting power at vote time (an export names the entity `entity_id` or `place_id`; both are read). A wallet that already voted here keeps its local fact, so nobody counts twice, and a later local vote replaces the imported one. Each entity is settled and recounted in its own transaction: a vote on a settled entity waits for that entity alone, and a stopped import keeps what it settled. A malformed line imports nothing and names itself. The import settles an entity once; a fresher export adds nothing to a settled entity, so export the rows after the old service stops taking votes. An entity the import covered takes its likes, dislikes, like rate and like score from the fact table alone, even after its imported voters withdraw; the mirrored totals, which count the same voters, stay out of its answer. The command prints the outcome as JSON (`read`, `imported`, `kept_local`, `settled`, `entities`); a later import leaves an entity it already covered alone, so importing the same export again changes nothing and a vote a wallet withdrew here stays withdrawn. Run the import before the likes routes of this node take votes: until the import covers an entity, a vote by a wallet the export already counts adds to the mirrored totals, a vote that wallet withdrew here returns with the export, and a vote re-cast with its exported value keeps the fresh voting power where the old service kept the stored one.

## Points of interest

A place derived from this node's scene deployments carries the `poi` category when one of its parcels is on the points-of-interest list that `POST /pois` serves: the lists mirror's copy (`EXPLORER_LISTS_SOURCE_URL`) plus the parcels an operator adds or hides through the admin POI routes. The list is applied after every full pass of `places-derive` and once a day by the `places-poi-category` job (first a day after boot), adding `poi` to an enabled Genesis place whose parcels are listed and removing it once none is. A scene's own `poi` tag counts for nothing. Disabled places and worlds keep their categories, and a mirrored place takes its categories from the upstream catalogue. Nothing is removed until the lists mirror holds the list, so a node without a lists source keeps the categories its places already hold, and parcels an operator adds there only add `poi`.

## Visits

A place's `user_visits` is the mirrored, network-wide figure when the place carries one. A place without one, such as a Genesis place derived from this node's content, answers the number of distinct wallets this node's presence archive saw in it over the last 30 days, or 0 when the archive never saw it. The `user_visits` order sorts on the same value. The `place-visits` job computes the local count every hour from `presence.scene_occupancy` into `explore.place_visits`. Each occupancy pointer counts for one enabled place: the place whose base position it is, or else one whose positions hold it. Ties go to the newest deployment, then to the smallest id. The mapping does not look at whether a place carries a mirrored figure: when a pointer maps to a mirrored place, that place keeps answering the mirrored figure and the local count is not shown, and a derived place on the same parcels gets no count and answers 0.

The local count covers only the population this node observes, not the whole network. That population is the scene rooms of this node's comms in the realm `PRESENCE_GENESIS_REALM` (`main`), for the 100 busiest scenes of each collector pass. A pass runs every `PRESENCE_SNAPSHOT_INTERVAL_SECS`, 300 s by default, so a visit shorter than the interval can fall between two passes. Worlds keep the mirrored figure, which is 0 upstream.

The archive is written only while the presence collector runs: `DATA_WRITES_ENABLED`, or `PRESENCE_COLLECTOR_ENABLED` when set. No posture turns it on for a mirror or an island, so by default a derived place answers 0. A mirror can run the collector without changing the figure of any mirrored place. Keep `PRESENCE_RETENTION_DAYS` unset or at 30 or more; a shorter retention shortens the window.

The old places service computed `user_visits` differently:

- It took a single scene-statistics entry per place: the entry for the base position, else the first of the place's positions that had one. This node merges the wallets of every pointer that maps to the place, so a wallet seen at two parcels of a place counts once.
- It answered 0 for a place without a statistics entry. This node answers the mirrored figure when the place carries one.

Live counts (`user_count`, `most_active`) read the latest collector pass in the same way and describe the same population.

## Moderation notices

A disable or a rating upgrade posts a Slack-compatible notice to `PLACES_MODERATION_WEBHOOK`; the events notices post to `SLACK_WEBHOOK` ([events](events.md)). Both are captured in the writing transaction as rows of one outbox, `explore.moderation_hooks` (`channel` is `events`, `places` or `places_ingestion`), and posted by the `moderation-hook` job every minute: six attempts with exponential backoff, rows kept thirty days, nothing posted before the node's first capture. The `events` and `places` channels are posted only with `OPS_WRITES_ENABLED`; the `places_ingestion` channel needs only its webhook ([ingestion notices](#ingestion-notices)). While the database has the table `explore.event_moderation_hooks`, every pass of the job first moves its pending rows into the outbox ([events](events.md)).

## Ingestion notices

`PLACES_INGESTION_WEBHOOK` (or `PLACES_INGESTION_WEBHOOK_FILE`) names a Slack-compatible webhook for what the `places-derive` job does to the catalogue it derives from this node's scenes and local worlds. Unset, the default, the job queues nothing and nothing is posted. Set, the job queues its notices on the `places_ingestion` channel of `explore.moderation_hooks` in the transaction that writes the change, and the `moderation-hook` job posts them, also on a node without `OPS_WRITES_ENABLED` (the moderation channels still need it). Set it on every replica that can hold the `places-derive` or `moderation-hook` lease. A notice is posted only within 24 hours of being queued: rows still undelivered when the webhook is unset are posted if it is set again within that time, and never after. Slack refuses a message whose thumbnail it cannot fetch; such a message is sent again without the image.

The notices:

- `:tada: New place added` (or `world`): a derived row that did not exist, with its What's On link (`PLACES_BASE_URL` with path `/whats-on`), title, description, id, the entity on the content server and the thumbnail.
- `:white_check_mark: Place updated` (or `World`): a derived row now built from another entity, a redeployment. The same body.
- `:x: N places overwritten in: <parcels>`: the derived places a pass removed because a new or updated place of the same pass covers one of their parcels, one notice per pass. A place removed with nothing in its parcels (an undeployment, an unpublish) has no notice.
- `:exclamation: There was an error`, once per entity and at most once per place per hour:
  - a scene whose stored `scene.json` cannot be read (a storage fault). The place keeps its last state and the read is retried every pass; more than 20 in one pass is one notice per hour while it lasts;
  - a scene whose stored `scene.json` is not a JSON object or exceeds 2 MiB. The place is derived from the deployment's metadata alone;
  - a scene deployment whose metadata names no scene or no base parcel, from which no place is derived.

  The last two notify only for deployments signed in the last 24 hours, so enabling the webhook, or syncing old content, does not report every malformed scene the node already holds; at most 20 are queued per pass, the rest on the next passes. Also: three failed full passes in a row.

Not notified: a `scene.json` that is withheld or missing from storage (it may become readable without a redeployment), and local worlds, whose listing is derived in SQL and never rejects a world scene.

The job tells these apart by the entity each derived row records (`raw.entity_id`, written whether the webhook is set or not), so a pass that changes nothing queues nothing, and a row written before that key existed takes it without a notice. Each notice carries a key naming its change (`dedupe_key`, unique per channel while the row is kept), so seeing the same change again queues nothing. One place or world posts at most one new and one updated notice per hour: a world redeployed in a loop posts its first change of each hour, not every redeployment. A pass, a fresh node's first included, queues at most 20 new and updated notices; the rest are counted in one summary. Rows the places mirror writes never notify.

## Content ratings

`PUT /api/places/{id}/rating` and `PUT /api/worlds/{id}/rating` take the old places service's rating codes. The stored code `RP`, which its PUT schema refuses, is accepted as well as `PR`; the code is answered verbatim. A disabled genesis place takes no rating or highlight, as the old service's update matched no such row; the rating audit row is written either way, and the route echoes the sent code as the old one did.

## Highlight images

`PUT /api/places/{id}/highlight` and `PUT /api/worlds/{id}/highlight` (an admin wallet's signed fetch) take an optional `highlighted_image` beside `highlighted`: an `https://` URL or a root-relative path such as `/images/places/banner.jpg`, in printable ASCII (percent-encode anything else), at most 2048 characters. The character after `https://` or `/` may be neither `/` nor `\`, so a protocol-relative value (`//host`, or `/\host`, which browsers read the same way) is refused. `null` clears the image, and a body without the key leaves it as it is. A malformed image answers the body's 400 before the admin check.

The console's `places/place-highlight` and `places/world-highlight` take the same `highlighted_image` and also `clear_highlighted_image`. The console form leaves a blank field out of the body, which keeps the image, so its "Clear image" option sends `clear_highlighted_image: true` to clear it. A clear with an image beside it is refused.

Root-relative paths are accepted because curated values already in the catalogue, such as `/images/places/...`, use them. The routes serve the value verbatim, so a client resolves such a path against the places site's origin, the only origin that serves those files.

The image is kept with the operator's ranking decisions in `explore.place_ranking`, so a places mirror pass or a re-derivation of the row keeps it, and a cleared image stays cleared even when the old places service still lists one. As with the highlight itself, a disabled place records nothing and the route echoes the requested image.

A world-scene place takes its world's image while its own overlay has none, as it takes its world's highlight. Its own image, or its own clear, wins.

The image shares its `explore.place_ranking` row, and that row's single `set_by`, with the ranking:

- A later ranking write, including the data team's daily replace, sets `set_by` to its own actor, so `set_by` no longer names who set the image. The highlight written in the same transaction records the operator in `explore.place_moderation.set_by` until the next moderation decision on the row.
- An image write marks the row as an operator decision, so the TS import of the old places service stops refreshing it (`tooling/migration/sources/places/MAPPING.md`). A ranking or ranking exclusion the row already held keeps that value; set it with the ranking routes to change it.

## Browser origins

The `/api` routes answer CORS for the old services' origin lists (decentraland.org and its subdomains, the places and events sites, local development ports). `EXPLORE_CORS_ORIGINS` appends patterns to every list: comma-separated regular expressions matched against the `Origin` header, for example `^https://explore\.example\.org$`. Each entry is a Rust regular expression anchored with `^` and `$`; `\d` means ASCII digits, and lookaheads and backreferences are not accepted. An entry without both anchors, or one that does not compile, refuses to start.

## Dates

Place and world records carry their dates as node's `Date#toJSON` writes them (`2026-01-01T00:00:00.000Z`), like the old service.

## Stored read columns

Both catalogue legs (`explore.place`, `explore.place_world_local`) store the guarded reads of the raw document that the lists order, filter and project: `like_score_num`, `like_rate_num`, `ranking_num`, `skybox_time_num`, `user_count_num`, `user_visits_num`, `settings_version_num`, `created_at_ts`, `updated_at_ts`, `disabled_at_ts` and the `textsearch` vector. They are generated columns, so the mirror and the local writers do not write them; a row pays the parse once at write time and a page comes from an index (`place_like_score_*_idx`, `place_textsearch_gin`, `place_owner_idx` and their local-leg twins) instead of parsing every row. the hash-named `utc_timestamp` function holds the date guard; `query.rs` pins every expression against the schema. A canonical world scene, which is not a table row, computes the same columns in its SELECT (`typed_columns_sql`). A list sorts, counts and cuts its keys in a `page` CTE and reads the columns of the page alone; the `like_score` order sorts each leg on the score the row answers, the recount's over the mirrored one, reading the sort keys from the leg's partial index.

## Genesis City world manifest

`GET /world-manifest.json` is the document the old places service uploads as `WorldManifest.json`: three lists of `"x,y"` parcels. `roads` is the road list, `occupied` every parcel an active Genesis scene covers, and `empty` the rest of the city's 92,598 parcels. Explorers read `occupied` as the whole city: it drives the terrain and which parcels wait for a scene.

Which document a node serves follows `WORLD_MANIFEST_UPSTREAM_URL` ([decision](../../../docs/adr/2026-12-04-world-manifest-computed-natively.md), which also records who reads the manifest from somewhere other than a node):

- **Unset** (the island and journey postures, or a mirror whose operator cleared it): the node computes the manifest from its own active scenes and its road list (`explorer-world-manifest`, a leased job that passes every 15 seconds). A deployment, an overwrite or an unpublish reaches the route at the next pass, or a minute after the previous change when that is later. A pass whose scene pointers, road list and held manifest are unchanged since the last one that had nothing to do repeats that result without composing the document again; it composes it at least every 5 minutes.
- **Set** (the mirror posture): the node keeps copying the upstream document once a day and serves the copy. It also computes its own and compares the two without serving it. The copy is fetched with the explorer mirrors: with `EXPLORER_MIRRORS_ENABLED=false` the route serves a copy an earlier pass stored, or answers 503 without one, and `serve` warns about that combination at startup.

The computed document follows the old places service (`decentraland/places@2269acb`, `calculateGenesisCityManifestPositions`) with one difference:

- A road scene's parcels are in both `roads` and `occupied`.
- An occupied parcel outside the city's coordinate list is still listed.
- No denylist is read: a denied scene's parcels stay occupied.
- Only Genesis scenes count. A world's scenes are not in the city.
- The difference: each list is sorted by `x`, then `y`. The old service writes them in no stated order. Sorting makes two computations of the same sets the same bytes, so the ETag changes only when a parcel does.

### What a computing node will not publish

A list that is too short hides scenes from every explorer that reads it, so the job holds back in three cases:

- **Content is not all here.** A node with `SYNC_ENABLED` computes nothing until its sync reports scenes ready. A node with no sync worker is not waited for, since nothing more is coming: it publishes what it holds. A node with `READ_THROUGH_ENABLED` and no sync holds only the scenes someone read, so it computes nothing and the route stays unavailable; name `WORLD_MANIFEST_UPSTREAM_URL` there, with the explorer mirrors on, to serve the copy.
- **The city shrank drastically.** A manifest with under half the held one's occupied parcels is kept back for one hour of unbroken computation, then accepted. The job logs an error when it starts holding (`the computed world manifest has under half the held one's occupied parcels`) and a warning when it accepts. The hour is counted by the process that holds the job's lease, so a restart starts it again. So does any pass that did not compute the smaller manifest: one that waited for content, one that failed, or one whose manifest was no longer under half.
- **No Genesis scene is active.** There is no manifest without an occupied parcel. Nothing is written, a held one is removed after the same hour, and the route answers 503 (`source: world-manifest`).

A change is also published at most once a minute.

### Comparing before retiring the copy

On a node that keeps the copy, `GET /mirrors` reports the comparison as `worldManifestNative`, read from the `world-manifest-native` pass marker so every process answers the same:

```json
{
  "mode": "compare",
  "state": "compared",
  "native": { "blob": "bafk-example-computed", "occupied": 3, "roads": 9434, "empty": 83161 },
  "copy": {
    "blob": "bafk-example-copy",
    "onlyNative": { "occupied": 1, "roads": 0, "empty": 0 },
    "onlyCopy": { "occupied": 0, "roads": 0, "empty": 1 },
    "unparsed": 0
  }
}
```

`onlyNative` counts the parcels only the computed document lists and `onlyCopy` those only the copy lists, per list; the two agree when all six are 0. The job logs the counts when they change (`computed world manifest compared with the copy`). `state` is `waiting`, with the reason in `detail`, while the node's scenes are not all here: no comparison is made then. The copy is fetched daily and the computation follows deployments, so a difference of a few parcels right after a deployment is expected.

On a computing node `mode` is `serve` and `state` says what the last pass did: `published`, `current`, `heldBack` (the one-minute floor), `shrinkHeld`, `withdrawn`, `empty`, `waiting`, or `overtaken` (another process wrote the row first).

### Caching

A copy is served `Cache-Control: max-age=86400`, as it changes once a day. A computed manifest is served `Cache-Control: no-cache` with the blob id as its `ETag`: a client asks before each use and an unchanged manifest costs a 304 with no body. The `If-None-Match` comparison is weak, so a tag a CDN weakened (`W/"…"`) still gets the 304. A `max-age` would hide a newly occupied parcel from a client for as long as it lasted.
