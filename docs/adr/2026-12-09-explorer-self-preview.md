# ADR: Explorer self-preview sessions

- Status: Proposed
- Date: 2026-12-09

## Context

Creators and QA need to see wearables and emotes on their own avatar before they own them: items
published on Ethereum or Polygon that the account does not hold, and, later, items still in the
builder. Outside such a session the Explorer's Backpack lists only owned items, and every look
change is deployed as the account's profile.

The options must stay compatible with the links already sent: the existing desktop client accepts
`--self-preview-wearables`, `--self-preview-emotes`, `--self-preview-builder-collections` and
`--force-open-backpack`, and the `decentraland://` links that the desktop client and `/create`
open carry the same keys.

## Decision

The Explorer takes four launch options, read once at start and fixed for the session:

| Flag | Web param | Deep link key | Value |
| --- | --- | --- | --- |
| `--self-preview-builder-collections` | `selfPreviewBuilderCollections` | `self-preview-builder-collections` | builder collection UUIDs, comma separated |
| `--self-preview-wearables` | `selfPreviewWearables` | `self-preview-wearables` | wearable URNs, comma separated |
| `--self-preview-emotes` | `selfPreviewEmotes` | `self-preview-emotes` | emote URNs, comma separated |
| `--force-open-backpack` | `forceOpenBackpack` | `force-open-backpack=true` | flag |

- A session whose launch lists name any value is a **self-preview session**, even when every value
  is invalid. Each list keeps at most 50 entries; a malformed UUID, or a URN that does not parse or
  holds characters outside `[A-Za-z0-9._-]` in a segment, is skipped with a warning and counted
  (`skipped`). The lists are checked once, at launch.
- **Builder collections list their unpublished items.** The HUD's bridge reads each collection's
  items from the builder service (`GET /v1/collections/{id}/items`, signed by the account) and,
  where the builder serves it, a short-lived read grant for its files
  (`GET /v1/collections/{id}/preview-grant`, which grants file reads under
  `/v1/storage/preview/<grant>/contents/`), then hands the items to the engine (`BevyExplorerApi.setPreviewCollection`). The engine checks each collection
  again, failing closed: the session launched with its id, its file prefix is exactly the
  resolved builder service's `/v1/storage/contents/` or `/v1/storage/preview/<grant>/contents/`
  with a single-segment grant, and at most 500 items, and per item 300 files, 64 KiB of
  metadata and 512-byte file names. Each item becomes an off-chain collectible,
  `urn:decentraland:off-chain:builder-preview:<item id>`, whose entity document the engine
  composes and serves from memory, only to reads of that item's own collection: a scene whose
  content map names the document's hash gets nothing. A published item's URN is never
  overridden.
- **Draft files stay out of every cache.** Files under the builder's `/v1/storage/` are a private
  prefix: never written to the disk or web cache, never joined to another read's download, never
  remembered as failed, and shown in logs and errors as the prefix and last segment only, so no
  grant reaches a log.
- **Grants are renewed.** The bridge mints a new grant three minutes before the old one expires
  and moves the registered files to it; after an expiry it missed, or when a file read answers
  401 (the engine reports it once per registration on `getSelfPreviewEventStream`), it registers
  the items again. Lists already shown are sent again with the new thumbnail URLs.
- **Only Decentraland's own builder is read unsigned.** `builder-api.decentraland.org`, `.zone`
  and `.today` have no grant route (404 or 405) and serve draft files unsigned, so their
  collections are read through `/v1/storage/contents/` and never renewed. On any other builder a
  missing grant route means the node can't serve the drafts: the collection fails as unavailable
  instead of reading files that would answer 404.
- A collection that cannot be listed or granted is left out and the Backpack's notice adds a line
  saying so: no access, not found, or the Builder could not be reached. The others still load.
- In builder mode the wearables grid lists the drafts first, then the launch wearable list or, when
  there is none, the owned items; one entry per URN. The Emotes tab lists the base emotes, the
  drafts and the launch emote list.
- In URN mode the Backpack's wearables grid and emotes list show the named items, resolved from
  the catalyst, instead of the account's owned items. The grid's category and search filter them;
  smart-only shows none. Base emotes stay listed.
- **Nothing is published.** Every profile edit, whatever the caller, goes through the engine's one
  profile queue, which applies it locally and submits nothing while the session is active; outfits
  are refused at their save with "Outfits are not saved while previewing unpublished items.", which the
  Backpack shows through its outfit error. A look change applies locally (`apply_local_edit`): the
  own avatar and the scene's own `getUserData` show it, and the version grows.
- **Peers see the published profile.** For a signed-in account or a guest, comms keeps
  announcing the profile it held when the session's first edit was made; a realm read during the
  session replaces that profile and keeps the local look. Signing in with another account ends the
  local view.
- An account that has never published a profile stays unpublished: its first deploy is refused
  like any other, and comms announces no profile for it during the session.
- Emotes are not filtered: playing a preview emote sends its URN to peers like any emote, and a
  peer that can resolve the URN plays it.
- The Backpack randomizer still draws from the owned and base catalogs; what it rolls stays local.
- The HUD says so twice: a sticky, dismissible toast on landing, and a notice under the Backpack
  while it is open ("You are previewing unpublished items. Changes to your avatar and profile are
  not saved.").
- `forceOpenBackpack` opens the Backpack once, on the first frame the world is shown with no menu
  open and a HUD listening for system actions.
- A running client receives no place link: on desktop the OS starts a new client for one. The
  test command `/open_deep_link` applies a link to the running client; it refuses one that names
  other lists than the running ones ("fixed when the client starts"), routes one naming the same
  lists, and ignores `force-open-backpack`.
- The engine answers the session to scenes with SystemApi rights through
  `BevyExplorerApi.getSelfPreview()` (`SelfPreviewOptions`); `setPreviewCollection` and
  `getSelfPreviewEventStream` are answered to the system scene only. `/self_preview_state` and the
  debug panel's "Self preview" section report the session, each collection's state and grant time
  left, and private read counts, with no grant or full URL; `/self_preview renew` asks for new
  grants.

## Feasibility and platform coverage

The outcome is "equip an item the account does not own and see it on the own avatar, with nothing
saved". The URN slice needs no new capability: the catalyst already serves any published item's
definition, the avatar renderer resolves any URN, and the deploy, outfits and profile paths are one
code path on every platform.

| Environment | Delivery | Covered by |
| --- | --- | --- |
| Web `/play` (Sites host) | entry-url params (launch table, no gate: the options only narrow what the session saves) | `system_api_types` web param tests and the generated `webParamTable.ts`; e2e `test/session.test.ts`; the HUD tests (`hosted/selfPreview.test.tsx`) |
| Web explorer (react-web host) | entry-url params | the bridge tests (`bridgeSelfPreview.test.ts`); e2e `self-preview` |
| Native desktop | flags and the `decentraland://` link | `cargo test` (deeplink, main, deep_link, profile, outfits); e2e `self-preview` with `DCL_E2E_TRANSPORT=native` |
| Headless scene server | not accepted | it has no profile or HUD |

A session that fails to resolve an item shows fewer items; it never saves.

Builder collections need the builder service's read-grant route
(`GET /v1/collections/{id}/preview-grant`). On a node whose builder does not serve it, every
builder collection fails as unavailable; Decentraland's own builder is read through its unsigned
contents route, with no renewal.

| Environment | Builder collections covered by |
| --- | --- |
| Web and native | `cargo test -p ipfs -p restricted_actions -p collectibles -p common`; the bridge tests (`bridgeBuilderPreview.test.ts`); the HUD tests (`hosted/selfPreview.test.tsx`); e2e `builder-preview` scenarios on native |

## Alternatives

- **Block only the Backpack's commit.** Scenes, the emote wheel and outfits save through other
  callers; refusing in the profile queue and the outfits save covers them all.
- **Let peers see the previewed look.** It would publish an unowned or unpublished item's look to
  every client, which is the deploy this session exists to avoid.
- **Give each draft a per-collection cache rule.** A smart wearable's scene copies its item's base
  URL into a derived collection, which a flag on the item's collection would not reach; a private
  URL prefix covers every read under it.
- **Take the draft's URN from the builder.** A draft keyed by its published URN would replace that
  item for every other avatar wearing it in the session.
- **Accept the lists from a runtime link.** The session's guarantees are set at start; other
  lists mid-session would mix owned and preview state in one Backpack.

## Consequences

- A tester sees their own look change while others keep seeing the published profile.
- Outfit saves fail while previewing, through the existing outfit error.
- Scenes that read the own profile see the local look; those that read it through the catalyst see
  the published one.
