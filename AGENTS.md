# dcl-one

`README.md` covers what this is and how to build, run and test it.

## Agent work and commits

- Keep accepted architecture in `docs/adr/` and reusable instructions in this tree.
- Keep agent instructions and skills usable across LLM providers and models; omit provider-specific metadata files.
- Keep plans, briefs, handoffs, task reports and review evidence in ignored `.agent-work/`; follow `services/catalyst/docs/comms/README.md` for specialist reporting. `services/catalyst/docs/comms/plans/` and `.superpowers/` stay local too.
- Before committing, capture accepted public architectural choices in ADRs and check the staged paths for working documents and sensitive data.
- Never commit working documents unless the user asks.
- Tracked documentation must stand alone without local plans or private ledger exports.
- For tracked documentation, ADRs, agent instructions, comments and PR prose, apply the [public-prose rule](rendering/bevy-explorer/docs/guidelines/contributing.md#public-prose), including its pre-publication search.
- Make focused edits; preserve other agents' work.
- Before merging a PR or enabling auto-merge, follow [PR merge verification](docs/pr-merge-verification.md).

For formal verification of LiveKit or networking decisions, or maintenance of
their proof evidence, use
[verify-dcl-networking](.claude/skills/verify-dcl-networking/SKILL.md).

To prove or reject a claim about multiplayer behaviour against a running stack
(a pull request that fixes a connection problem, a decision record, a bug report), use
[validate-multiplayer-claim](.claude/skills/validate-multiplayer-claim/SKILL.md).

## Design feasibility

- Before planning or implementing runtime features, resource policies or architecture
  changes that depend on platform capabilities, external services or cross-subsystem
  ownership, apply [the design feasibility gate](docs/design-feasibility.md).
  Its outcome and platform coverage decision precedes implementation planning;
  unresolved design blockers remain visible in PR review.

## Agentic roles documentation

- README `Agentic roles` lists every agent role: name, goal, main functions, relative link to its tracked definition or workflow.
- Adding, renaming, changing or removing a role updates that table in the same change, verified against the definitions.
- Describe local-only roles only from tracked workflows; never link ignored files.

## Scope

Code that serves none of these deliverables is removed, not kept for reference:

1. landing page;
2. What's On and discovery (places, events, map);
3. `/play`: Explorer (`rendering/bevy-explorer`), HUD (`library/ui/apps/hud`, `library/explorer-core`), its Sites web host (`apps/bevy-explorer/src/play`), desktop packaging (`apps/bevy-explorer`);
4. `/shop`: Marketplace and Store merged;
5. `/create`: creators landing, collections and curation; the Creator Hub desktop app `apps/creator-hub` (Electron app, `@dcl/inspector`, `@dcl/asset-packs`), with no web Creator Hub ([ADR](docs/adr/2026-11-19-creator-hub-desktop-only.md));
6. `apps/dcl-scene-cli`: the `@dcl/sdk-commands` rewrite;
7. `/docs`: the docs.decentraland.org rewrite;
8. page-coherence scripts (`apps/sites/scripts`);
9. one backend schema (`schemas/`);
10. the `catalyst` binary: every backend area behind one base domain;
11. the protocol (`library/protocol`): the `.proto` contract and the `@dcl/protocol` package;
12. the creator SDK (`library/js-sdk-toolchain`): the `@dcl/sdk` packages, built from the protocol beside it.

- Docs state current behavior, verified capabilities and next work; no transition histories or internal generation labels.
- Compare compatibility only against pinned `github.com/decentraland` repositories or dated Decentraland server captures.
- A recorded difference is not approval; identify unresolved gaps and their evidence in the review report.
- Check the current readiness evidence before claiming deployment or compatibility; missing evidence means the claim remains unverified.
- Write PR descriptions per `.github/PULL_REQUEST_TEMPLATE.md`.
- For schema, SQL, ingestion, mirrors or caches, apply `DATABASE.md`; state workload and invariants before choosing tables or indexes.
- A change to a `schemas/` table that a step of the TS import (`tooling/migration/`) writes or reads (its `source.toml` `targets` and load SQL) updates that step's load SQL, `MAPPING.md` and tests in the same change.
- Record measured performance changes in the task report; follow-ups are candidates until measured.
- Preserve wire, authorization and crash/resume contracts.
- Never reset an existing database to fit a changed schema.

## Code structure

- Read the [layout ADR](docs/adr/2026-10-19-organizing-library-services-folders.md) before adding, moving or renaming a folder or crate; record layout changes as a new ADR.
- `library/` depends only on library code.
- `library/protocol/proto` is the only `.proto` source ([ADR](docs/adr/2026-10-25-protocol-in-dcl-one.md)); `tooling/proto-source-check.py` fails on any other copy.
- JavaScript projects install with pnpm ([ADR](docs/adr/2026-11-13-pnpm-default-package-manager.md)); published `@dcl/*` packages carry nothing pnpm-specific.
- Reach other files through `env!("DCL_ONE_ROOT")`, never `../` chains.
- Domain crates follow `docs/module-layers.toml`; no upward dependency.
- Keep the fresh-schema bootstrap single.
- ops, presence, serve and main stay in the root crate.

## Ownership

- `explore`: discovery and explorer-facing APIs (places, events, map, realms, flags, client config), including durable world-scene place identities maintained inside deployment transactions; its identity trigger retains displaced exact (`world_name`, `entity_id`, `identity`) facts in `explore.world_scene_binding`, which Comms reads for unresolved legacy streaming notices without writing Explore; its schema trigger captures catalogue removals in `explore.place_removal_pending`, which comms reads and settles for moderation and ingress cleanup (below).
  - Explore's map grid (`api::map::build`) reads LAND and estates from the land-authz index on its published snapshot, and takes Shop's LAND and Estate legacy orders, open trades, LAND data names and rental listings through `src/serve_adapters.rs` (`ShopLandMarket`, over `shop::market::land_map`, with Shop's readiness and open-trade rules, run on the build's snapshot connection and bound to its chain). Its build job also reads the marks of those inputs every 5 s through the same adapter (`ShopLandMarket::marks`, over `land_map::land_market_marks`, each time in one REPEATABLE READ, READ ONLY transaction with the land-authz readiness and the clock, and once more in each build's snapshot at its clock): `shop.chain_cursor` (the nft and trade-events readiness, the nft cursor's `reorg_rewinds` and `rebuilds`), `shop.trades_mirror` (the trades readiness, through `trades::readiness_on`), the two registries' `shop.nft_order` and `shop.land_data` counts and newest positions, and digests of the open trades and rental listings the build reads. The trade digest checks the signer's published LAND/Estate ownership and same-token transfers past that publication. Explore reads no `shop.*` or `signatures.*` table itself. Changing what `land_map` returns or reads for the marks updates this line and `DATABASE.md` "Map grid build workload" in the same change.
  - Explore reaches social by shared SQL on exactly three edges, the current contract: it reads `social.communities` and `social.community_members` (one `EXISTS` per community-event write: the community active and not suspended, the signer its owner or an owner/moderator member; explore never writes those rows), and it inserts `social.event_notification_intents` rows (one per event notice, in the event's own transaction, carrying the event snapshot; social owns the table, processes the rows and deletes processed ones after its retention window; explore never updates or deletes them). Its removal capture trigger also reads `social.scene_admins` (`place_id`, `admin_address`, `added_by`, `active`) at removal creation: for a Genesis place it freezes the normalized valid active admin wallets of the base parcel into `explore.place_removal_pending.recipients`; for a World it freezes the exact scene place keys into `admin_keys` and each active admin there with its granter into `admin_grants`, and comms checks those granters' world-wide authority before telling them; this is a plain MVCC read with no Social row locks or writes. Changing a column any edge reads or writes updates this paragraph in the same change.
- `social` owns badges; its badge processor reads, never writes, other areas' tables by shared SQL: `content.deployments` and `content.active_pointers` (deployments by `id`, scene titles, wearable rarity), and on Polygon `shop.items`, `shop.collections`, `shop.sale_event`, `shop.trade_event`, `shop.nft_event`, `shop.chain_cursor` (an index's published block, its `chain_id` binding and `quarantined_at`), and the catalogue's state through `catalyst_chain_index::catalogue` (`STATE_COLUMNS`: `shop.collection_projection`, the `collections` cursor of `shop.chain_cursor`, `shop.collection_event` past the publication, and `shop.mirror_state`, a mirror's complete pass). Changing a column it reads updates this paragraph and `DATABASE.md` "Badge processor" in the same change.
- `builder` admits its committee routes from the Polygon committee index by shared SQL: it reads, never writes, `shop.committee_event` (`network`, `block_number`, `log_index`, `member`, `is_member`) and `shop.chain_cursor` (`indexer`, `network`, `full_history`, `chain_id`, `quarantined_at`, `folded_block`, `folded_at`: the `committee` index's published block, its binding to Polygon and its age). Changing a column it reads updates this paragraph and `DATABASE.md` "Curation committee" in the same change.
- `shared::notifications` is the one write path into `social.notifications` and its email delivery rows for every producer, Social and Shop alike; Social owns those tables, reads them, delivers the email and keeps the templates, and `with_emailable_kinds!` is the one list of templated types both use. Shop depends on neither Social, Comms nor Explore: it reads flag documents through `shared::feature_flags` and serves the Registry's CORS from `shared::cors`; `serve` hands it Social's mailer and profile-image renderer, hands Comms its name owners, hands Explore's map grid its LAND listings and hands Social's first-wear producer its catalogue (`ShopBuyableItems`, over `shop::market::catalog::on_sale_item`) (`src/serve_adapters.rs`).
- `worlds`: world catalogues, deployments, permissions, world/player storage, encrypted env values, SDK7 scene hosting with per-scene isolation, limits and cancellation. Its scene host reads Social-owned `social.world_access_rechecks` (`world_name`, `revision`) before and after admission and during mandatory local-connection recovery; it never claims or deletes that retry work. The `worlds_host_access_change` trigger advances its retained revision/cutoff/schedule on actual changes to `worlds.worlds` (`access_type`, `access_secret_hash`, `access_nft`), including SQL and mirror writes. Changes update this ownership edge and DATABASE.md.
- Guest code reaches storage through a scoped host API, never the shared pool.
- Service crates declare their own metrics and record through `library/dcl-metrics`. Each Catalyst process composes its declarations and exposes one canonical Prometheus scrape. See the [shared metrics ADR](docs/adr/2026-11-24-shared-service-metrics.md).
- `comms` (layer 8): Pulse, the archipelago connector (`/ws`), the gatekeeper (admission, moderation, player reports, voice, streaming, LiveKit webhook, room events), the Cast presenter (`cast_presenter`, its LiveKit side in `cast-bot` processes) and presence; all but Pulse and `cast-bot` run in `catalyst serve`.
  - Worlds supplies access and scene identity via `comms::interfaces`; social supplies membership, privacy and notification persistence via `SocialDirectory` and keeps MLS.
  - Comms owns streaming lifecycle and cleanup intent; social owns notification delivery records.
  - The Cast presenter composes for clients only with `CAST_PRESENTER_PUBLIC_URL`: its state names a slide only when the session keeps that slide's picture, the picture route reads session memory alone, and the `presentation` SCREENSHARE track stays for the clients that show it. Preserve the [client composition decision](docs/adr/2026-11-20-cast-client-composition.md).
  - Comms depends on no Explore code. The gatekeeper's removal reader (`gatekeeper::removed_places`) reaches Explore by shared SQL: it reads place context from `explore.place_indexed`, `content.active_pointers` and `content.deployments`; on `explore.place_removal_pending` it reads due rows, sets `owner_address` (only when empty), `cleaned_at` (in its cleanup transaction), `admin_grants` (in that same transaction, before external notification lookups, it adds the [admin, granter] pairs of the World grants the cleanup ends, so each keeps its original granter), `recipients`, `recipients_resolved`, `recipient_cursor`, `attempts` and `retry_at`, deletes a cleaned row, and deletes the place's `explore.place_removal_state` row once neither `explore.place` nor `explore.place_world_local` holds the place and no `explore.place_removal_pending` row for it remains. Social owns `social.scene_admins` (`schemas/40_social.sql`): the gatekeeper writes it (`/scene-admin`, this cleanup) and the worlds policy reads it by shared SQL (`worlds::policy::Policy::is_admin`: `place_id`, `admin_address`, `active`). Its cleanup of a removed place revokes `social.scene_admins` grants and deletes `social.scene_bans` rows made before the removal: for a world place it reads `explore.world_scene_place` (`world_name`, `identity`, `active`) and the queued exact `admin_keys`, revokes the grants on the places of the world's active scenes and on those keys, and deletes the bans on the world's `<world>:<base>` keys; for a Genesis place it reads `explore.place` (`world`, `disabled`, `base_position`) and revokes the grants and deletes the bans on the base parcel only when no enabled place has that base. Explore's trigger alone inserts those rows and freezes `admin_keys` from active identities and the catalogue's `removal_admin_keys`, plus the Genesis base's active admin addresses in `recipients`; Explore preserves those keys before final world-scene retirement and clears catalogue evidence only on an actual scene insertion. Historical feed seeding, and the first sighting of an already-disabled place inserted into a catalogue leg the other leg lacks (an import), set `notify=false`. After safety cleanup commits, the gatekeeper resolves recipients once by `streaming_notifications::recipients` (world scene admins only when their granter holds the world authority) and checkpoints each delivery from that saved snapshot. Stream credentials retain the bound scene's `admin_place_key` for notifications after identity retirement; unresolved legacy notices also read `explore.world_scene_binding` (`world_name`, `entity_id`, `identity`) and accept only a unique exact identity across retained and current bindings, as does the startup backfill. Binding SQL errors/timeouts remain pending; successful missing/ambiguous canonical World bindings complete for the owner and permission holders without scene admins. Original place context is captured before binding recovery and checkpointed before further fallible retry work; saved context is never replaced by live catalogue data. The same cleanup ends the stream keys of the removed place; a removed world ends the keys of all its scenes, by their rooms. The stream key verbs read `explore.place` and `explore.place_world_local` (`world`, `world_name`) so a world scene mints, resets and presents only while its world is listed, and a revocation reads `explore.world_scene_place` and `explore.world_scene_binding` (`world_name`, `entity_id`, `identity`) to tell whether a replaced key was its scene's. Changing a column it reads or writes updates this paragraph and `DATABASE.md` "Place removal feed", "Scene admin grants", "Scene bans" and "Scene stream keys" in the same change. Explore's live counts take the gatekeeper's participants through `src/serve_adapters.rs`.
  - Root `serve_authority` owns the per-process listener for `new_deployment` and `world_authority`, holding one serve-pool checkout when the pool has at least two slots. It queues bounded Comms hints and wakes mandatory Worlds host recovery; a single-slot pool uses periodic recovery alone. Comms keeps its fleet lease for stream-key rechecks and reads `content.deployments` (`id`, `entity_id`, `deleter_deployment`) by shared SQL without writing those tables. The world channel comes from `worlds.notify_world_authority` and `worlds.queue_host_access_change`. Changing a channel, payload, trigger or shared column updates `DATABASE.md` "Stream key notifications" in the same change.
  - Comms enforces access through local calls and its own SQL: owner/player/host scopes, one room resolver, one LiveKit/WebSocket transport; LiveKit media stays external.
  - The gatekeeper's player report intake (`gatekeeper::reports`, nested at `/report-user`) writes `social.player_reports` and `social.player_report_evidence` by shared SQL (each slot keeps `source_key`, the client address bucket of its presign, for that address's share of the node's bound) and keeps the evidence bytes in `storage`, one body for each slot; the `social` writes switch gates the whole area, and `STORAGE_WRITERS` in `shared::writes` names that plane. Changing a column of either table updates this paragraph and `DATABASE.md` "Player report intake workload" in the same change.
  - Pulse keeps assignments and unfinished takeovers in process memory, persists nothing, admits only from its room-authority response and imports nothing from the gatekeeper.
  - The root owns the Pulse deployment session lease and writes only `social.pulse_authority_generation` (`deployment_audience`, `epoch`, `source_incarnation`, `updated_at`) through its control connection. Pulse receives the immutable `interfaces::PulseGeneration` binding and loss signal; Gatekeeper checks it through its existing pool before selected SQL authority, credential minting and final delivery. Changing this metadata or its private discovery/HTTP contracts updates this paragraph, `DATABASE.md` and [comms ownership](services/catalyst/docs/comms/comms-crate.md#deployment-generation-ownership). Preserve the [generation fencing decision](docs/adr/2026-11-16-pulse-generation-fencing.md), including finite issued permissions, coordinated upgrade and closed-admission restore.
  - Comms owns `social.room_metadata_projection` and `social.room_presenters`: normalized presenter authority scoped to room SID, manual-edit/session guards, and complete metadata repair progress. `gatekeeper::room_metadata` reads existing moderation authority, projects all owned fields and recovers on every serve independently of fleet leases. Stored room inventory cannot erase or replace established grants; successor adoption combines an authenticated room SID, capability-gated exact ACTIVE participant read and captured projection/session SQL guards. Demotion shares the webhook endpoint capability declaration; no SQL transaction spans that read. Cast commands read SQL membership for the SID supplied by cast-bot's private `ready` message; projected metadata alone cannot authorize them. Changes update `DATABASE.md` "Room presenter authority and projection workload" and the [presenter authority decision](docs/adr/2026-12-01-room-presenter-authority.md). Comms also owns `social.world_lobby_metadata` and `social.world_lobby_members`: logical lobby moderation delivery facts, written atomically with authorized scene operations even on media-disabled replicas and sealed by World removal before canonical cleanup. They preserve per-address operation semantics across scenes, never supply admission authority, and survive physical SID changes. The existing projector seeds registered lobbies once and repairs both arrays; see `DATABASE.md` "World lobby moderation projection workload".
  - Comms owns the durable LiveKit webhook tables (`social.livekit_webhook_*`): verified event receipts, room/session and ingress ordering, bounded effect/recovery progress and intake accounting. Its receipts retain the initially enabled badge/credit receiver set and each accepted owner independently of the recovering replica's write switches; a missing required owner stays pending. Its voice lifecycle adds `webhook_version` stamps to `social.community_voice_chat_users` and `social.private_voice_chat_participants`; every update changes the stamp, so delayed cleanup cannot erase replacement membership. It reads and conditionally writes `social.scene_stream_access` (`id`, `ingress_id`, `active`, `streaming`, `streaming_start_time`, `streaming_state_version`) for ingress observations. Every serve runs recovery independently of fleet jobs, through the shared pool. No SQL transaction spans a provider request. Changing these columns or contracts updates `DATABASE.md` “LiveKit webhook authority and recovery workload” and Comms ownership in the same change.
  - Only the gatekeeper holds the LiveKit key, mints/verifies the relay admission proof and applies live room policy; it owns cleanup receipts and acknowledges retained takeovers.
  - The community chat message router (`catalyst-message-router`, crate `services/catalyst/message-router`) runs as its own process, holds no LiveKit secret (its token comes from the gatekeeper's `/internal/message-router/token/v1`) and reaches social by shared SQL: it reads `social.community_members` (`community_id`, `member_address`) and `social.communities` (`id`, `active`, `suspended`) and never writes them. Changing a column it reads updates this paragraph and `DATABASE.md` "Message router workload" in the same change.
  - Pulse runs in its own process unless a load measurement shows the loop is unaffected in-process.
  - The connector is part of the gatekeeper (local calls); Pulse and `serve` share the NATS subjects in `comms::protocol::bus`.
  - Pulse alone owns the legacy Archipelago statistics population, independently of native ownership and without peer expiry. The connector forwards authenticated heartbeat/disconnect observations; its retained room assignments serve enforcement only. `comms::stats` supplies read-only complete snapshots to HTTP, content/about/realms and the presence archive; one archive pass retains one snapshot across content I/O. Hot scenes use serve's existing content pool and shared content denylist before projection and top-100 selection; thumbnails name `CONTENT_URL`, or this node's `/content` when it is unset, with trailing slashes stripped. Preserve the accepted [local source semantics](docs/adr/2026-11-12-stats-local-content-source.md) when changing enrichment.
  - Ordinary `/ws` registration commits the verified session independently of SQL room work. The connector publishes completion-ranked legacy v2 intents; active native Pulse registration retains priority. Gatekeeper owns selected realm acquisition and renewal, retains exact uncertain mutations with their work credits, and conditionally reconciles them. Selected retries retire from an explicit current-source complete-view absence proof or a registered older epoch after a complete current-generation discovery pass and the operation-grant barrier. Both paths require exact SQL settlement and local identity/handle guards; complete-current-view wallets keep exact predecessors until reseeding, while absent wallets can free capacity. Unidentified sources and unfinished obligations remain retained. Sockets borrow committed bindings for delivery and never renew or release them. Fresh unknown foreign rows remain conflicts; ownership loss stops renewal and uses the existing finite lease. Preserve the coordinated maintenance cutover in the selected-room ADR.
  - Only the primary `serve` (`FLEET_JOBS_ENABLED`) serves `/ws` and the island subscriber.
  - Social replicas derive online status from Pulse's wallet topology over NATS united with World presence (being inside a World counts as online): every `serve` applies each replica's World join and leave from `comms.room_events.v1` as it arrives, and its complete LiveKit reads correct missed events; every `serve` recovers room occupancy through the gatekeeper's LiveKit adapter; presence owns observations, source age and public/admission projections. Preserve the [World presence decision](docs/adr/2026-11-21-world-presence-counts-as-online.md).
- `storage`: the shared hash-addressed blob store.
- `shop::credits::goals` owns seasonal MANA rewards, separately from the paid USD ledger. Its photo worker reads `camera_reel.photo_events` (`id`, `kind`, `photo_id`, `user_address`, `payload`, `created_at`). Eligibility reads `social.subscriptions` (`address`, `email`), and policy reads `explore_api.feature_flags_local` (`app`, `name`, `value`). Room goals consume verified join and leave facts through `serve_adapters::CreditsRoomEvents` and exact participant session observations from `comms::presence::Presence::session_observed_at`. The stay resolver reads `explore.event` (`id`, `approved`, `rejected`, `deleted`, `origin`, `fetched_at`, `world`, `server_lower`, `coordinates_x`, `coordinates_y`, `start_at`, `finish_at`, `next_start_at`, `next_finish_at`, `recurrent`, `duration_ms`, `recurrence_dates`), `explore.mirror_state` (`mirror`, `source_url`, `next_offset`, `last_pass_complete`, `pass_started_at`, `last_complete_pass_at`, `adopted_at`) and `content.deployments` (`id`, `entity_id`, `entity_type`, `entity_timestamp`, `entity_pointers`, `deleter_deployment`). It writes none of those shared rows. Goal progress, receipt, signed grant and notification commit together through the transaction-aware notification writer (`shared::notifications`). Changing a shared column updates this paragraph and `DATABASE.md` in the same change.
- `shop::credits::receipts` sends the purchase receipt email through its own outbox, `credits.purchase_receipts`, and the Social mailer that `serve` hands it (`serve_adapters::ShopMailer`). It does not use `shared::notifications`, because those delivery rows need an inbox entry, mail only the account's email and render Social's template. A receipt with no Checkout address reads `social.subscriptions` (`address`, `email`) by SQL and writes nothing there. The greeting's claimed name comes from Shop's own profile reader (`market::profiles::claimed_name`) within a 3 s deadline. Changing a shared column updates this paragraph and `DATABASE.md` in the same change.
- Domain ownership is not a separate deployable; keep the shared SQL and process contracts.

- Prefer the smallest readable implementation: no forwarding layers, internal HTTP hops or per-service pools; direct SQL and a passed transaction for atomic writes.
- A new crate needs an independent consumer or a concrete build requirement.
- Preserve external API paths and room names when code moves.
- Shop absorbs every Marketplace feature (resales, bids, LAND, NAME resale, listing, owners and sales, lists), shown
  only to a web3 wallet session while the `dapps-shop-marketplace-features` rollout is on
  (`apps/ui3/src/shop/market/access.tsx`); web2 sessions never see them. Web3 means a web3 sign-in sites recorded
  (`apps/sites/src/data/lib/auth/signin-kind.ts`) with a wallet here to sign, never an installed extension alone. One
  exception: the in-world HUD outside the web shell (desktop, native) cannot buy or tell the wallet, so a signed-in
  player who is not a guest may browse resales there, and the web Shop decides again. New and migrated Shop code
  follows `docs/web-app-standards.md` and `docs/ui-standards.md`.
- Credits are the main payment option; logged-in web3 wallets also see MANA.
- LAND and every secondary sale are MANA-only.
- Enforce eligibility in backend and settlement, including legacy routes; hiding a button is insufficient.

## Self-contained, public tree

- Never add a dependency on a sibling checkout.
- `rendering/bevy-explorer/source` is its own workspace; integration lives in `apps/bevy-explorer`, including the Sites `/play` web host (`src/play`), which Sites compiles.
- `rendering/avatar-preview` is its own workspace that links named Explorer crates by path and repeats the Explorer's patch table; it builds single-threaded wasm and never copies Explorer code ([ADR](docs/adr/2026-11-05-avatar-preview-renderer.md)).
- Keep component licenses and pins (`upstream.lock.json`, `abgen-release.lock`, `livekit-release.lock`, `tooling/uuav/ffmpeg-windows.json`).
- Regenerate `.github/CODEOWNERS` from `ownership.json` with `tooling/owners.py`.
- No machine names, private addresses, home paths, personal emails or the operator's domain; deployments supply them via gitignored config.
- Never delete the gitignored `credentials` and `data` directories.
- `/docs` data is `apps/sites/content/docs` (`pnpm gen:docs-content`); media is Git LFS.

## UI standards

Before changing web UI in `apps/` (including the Play HUD in
`apps/bevy-explorer/src/play/`), `library/ui/` (including the Explorer HUD UI in
`library/ui/apps/hud/`, shared by both HUD hosts) or
`rendering/bevy-explorer/source/react-web/`, read and follow
[`docs/ui-standards.md`](docs/ui-standards.md). It defines component styling,
shared foundations and components, accessibility, migration and verification.
In the library-first paths its
[Composition](docs/ui-standards.md#composition) section lists, use the
components `@dcl/one-ui` exports before building or importing another; the
Explorer HUD and Creator Hub keep their own kits for now. The same section says
what to do when a component is missing, and the standard's
[review checklist](docs/ui-standards.md#review-checklist) is what a review of
UI changes checks.
To implement a Figma design, follow the `implement-figma-design` skill in
`.claude/skills/`; it resolves each component to the library instead of
recreating it. To port a capture into `library/ui`, follow
`maintain-figma-library`.

Shared UI is imported only from `@dcl/one-ui`, never from a subpath (stylesheets excepted).

State, data fetching and structure follow [`docs/web-app-standards.md`](docs/web-app-standards.md), and tests follow [`docs/frontend-testing.md`](docs/frontend-testing.md).

## Explorer automation

The end-to-end suite in `apps/bevy-explorer/e2e` and the Explorer's console surface it drives
(`rendering/bevy-explorer/source`: `src/automation.rs`, `src/world_state.rs`,
`library/explorer-core/lib/hudAutomation.ts`, `local-harness/web-driver`, documented in the readme's
"Agents and tests") read the code they test, so a change to that code updates them in the same
change. That is any of: a HUD control's role, accessible name, placeholder, `aria-*` state or
visibility; a page's heading or tablist; a key binding; a console command's name, arguments or
reply; a launch option or the trusted-input contract; a visual scene, its parcels or the capture
window; a move of a path under `apps/bevy-explorer` (except under `apps/bevy-explorer/src/play`, which the
suite does not read), `tooling/bevy-e2e-*.py` or the workflow
`bevy-explorer-e2e.yml`; a rename of the CI workflow, its jobs or the web artifact.
`apps/bevy-explorer/e2e/README.md`, "Keeping the suite true", maps each change to what it touches
and the checks to run.

The comms end-to-end tool in `services/catalyst/comms-e2e` drives the same console and also
starts `harness-util join` (`rendering/bevy-explorer/source/local-harness/presence/harness-util`)
as its LiveKit client, so a change to either updates it in the same change: the reply of
`/world_state`, `/pulse_state`, `/connectivity_state` or `/transport_state` (read by
`src/explorer.rs` and `src/scenarios/explorer.rs`), a launch option it passes (`src/explorer.rs`),
or the `join` line protocol, its stdin commands and stdout JSON events (`src/livekit.rs`). Its
README, "What the explorer answers", lists the replies it reads; `cargo test -p
catalyst-comms-e2e` covers the parsers, and the explorer scenarios check them against a build.
