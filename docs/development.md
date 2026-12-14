# Local development

Needs [Nix with flakes](https://nix.dev/install-nix) on Apple Silicon macOS,
Linux or WSL2 (clone outside `/mnt/c`).

```sh
git clone https://github.com/decentraland/dcl-one.git foundation  # GIT_LFS_SKIP_SMUDGE=1: skip docs media
cd foundation
nix develop                        # FOUNDATION_DEV_AUTOSTART=0: no services
nix develop --command make check   # non-interactive: never starts services
```

`flake.nix` pins nixpkgs to a nixos-unstable commit. The Update nixpkgs workflow
proposes the current tip on the first of each month; `python3
tooling/nixpkgs-update.py` does the same locally.

`nix develop` starts a per-checkout PostgreSQL 18, API, Sites, LiveKit with its
RTMP Ingress and Valkey, NATS and Pulse that outlive the shell and reload on edits.

Ports, from base 5210 (`FOUNDATION_DEV_PORT` on first use; saved in
`.cache/dev/settings.json`): API and `/ws` +0, its metrics +1, Sites and Pulse WebTransport +2,
PostgreSQL +3, LiveKit +4..+6, index metrics on TCP +6, Pulse ENet and `/metrics` +7, NATS +8, its
monitor +9. Behind a [public origin](#serving-over-https) Pulse's ENet is UDP 7777 instead.
The ingress takes the first free block 10000 above the base (`ingress_port`):
Valkey +0, RTMP +1 (every interface), the ingress relay +2, health +3 and the message
router's `/metrics` and `/health` +4. An occupied saved port fails startup.

A stream key from `/scene-stream-access` streams to the `rtmp://…/x` URL it comes with
(`foundation-dev status` prints it). Behind a public origin that URL names the origin's
host, so its RTMP port must be reachable there directly: a TLS front or an HTTP tunnel
does not carry RTMP. The ingress needs a minute or two on its first start while
GStreamer scans its plugins. A stack started before the ingress existed needs
`foundation-dev down`, then `up`.

| `foundation-dev …` | Action |
| --- | --- |
| `status` | URLs, health, Pulse SPKI hash |
| `wait --timeout 1800` | Wait for readiness |
| `logs`, `restart <service>` | After lockfile changes restart `web-install`, then `sites` |
| `up`, `down` | Start or attach, stop (`--postgres-only`) |
| `profile mirror\|testnet\|offline` | Switch profile while stopped |
| `origin https://host[:port] [--cert … --key …]`, `origin local` | Serve behind a TLS front while stopped (below) |
| `service install\|uninstall` | Login service (WSL: `systemd=true`) |
| `trades-snapshot <file>` | Snapshot for `FOUNDATION_DEV_TRADES_SNAPSHOT` |
| `env` | App URLs, `FOUNDATION_DEV_TEST_DATABASE_URL`, `FOUNDATION_DEV_STACK_PROFILE` |

Without this Chrome profile, `/play` logs `pulse: webtransport connect failed`
and shows no other avatars:

```sh
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --user-data-dir="$(mktemp -d)" \
  --webtransport-developer-mode --ignore-certificate-errors-spki-list=<hash from status>
```

Community chat needs the message router, which the stack runs only when
`.cache/dev/settings.json` names its binary:

```sh
(cd services/catalyst && cargo build -p catalyst-message-router --features livekit --bin catalyst-message-router)
# settings.json: "message_router_bin": "<checkout>/services/catalyst/target/debug/catalyst-message-router"
foundation-dev down && foundation-dev up
```

The `message-router` task then starts after LiveKit and the API, restarts
whenever it exits with an error (as Pulse does), and is ready once its
`/health/ready` on `ingress_port + 4` answers. It signs its token requests with the generated
`MESSAGE_ROUTER_KEY`, and the API mints its LiveKit identity. That identity is
`message-router-prd-0` on loopback or behind an origin with a port, and
`message-router-dev-0` behind a bare host. Those are the identities `/play`'s
Explorer trusts. A native Explorer trusts `-dev-0` only when started with a
`--base-domain` other than decentraland.org. With `public_origin` on a bare host,
chat routes only from the page at that origin: `foundation-dev desktop` and a
browser on the loopback URL keep decentraland.org and look for `-prd-0`. A path
that is not executable only prints a warning.

`/about` answers 503 while Pulse is down. Pulse exits when it loses its generation lease (a PostgreSQL
restart, or a keepalive slower than the lease after sleep or under load), and the supervisor starts it
again with a fresh generation, without limit. A stack started before this policy keeps the old one until
`foundation-dev down` and `up`.

## Data profiles

- `mirror` (default) mirrors catalogues hourly and reads content and worlds through on a miss; places, worlds and events answer 503 until their first pass.
- `WORLDS_READ_THROUGH_TRUST_UPSTREAM_GRANTS` trusts the upstream's deployer list; it is not verification.
- Deployments answer 503 except profiles (`SERVE_UNSYNCED_DEPLOY_TYPES=profile`); nothing is written upstream.
- `offline` (`FOUNDATION_DEV_PROFILE=offline`) starts empty for local deployments. It runs no collections mirror, so the `/create` builder's draft routes answer 503 on it; `mirror` and `testnet` serve them once the first Polygon collections pass completes.
- On `mirror` and `testnet`, `/create`'s builder reads its network's Polygon RPC (`RPC_ENDPOINT_POLYGON`), and once the stack is up `foundation-dev` asks the node for the base avatar wearables, which read-through copies from `SYNC_SOURCE` within a few minutes; until then `/create`'s base wearable pickers are empty. Browse at `127.0.0.1` or `localhost` alike: the page takes the token metadata base from the node's `/about`.
- On `mirror` and `testnet`, the builder reads Polygon chain changes (a publication, an approval, a transfer) from the collections mirror, so they reach `/create` 5 to 15 minutes after their block; production's collections index takes seconds ([ADR](adr/2026-12-13-builder-chain-state-from-the-collections-index.md)). For production timing, stop the stack, set `"collections_index": true` in `.cache/dev/settings.json` and start it: the index then walks Polygon and owns its catalogue. The first walk took about 3 hours of an awake machine on Amoy (keep it awake, for example with `caffeinate -i`); a mainnet walk is not measured. Until it publishes, the builder keeps reading the mirror. Keep the setting on for that database: once the index owns Polygon, turning it off freezes the catalogue at its last publication, and the builder's writes and access decisions (and the Shop's priced Polygon reads) answer 503 once that is more than 30 minutes old (`DATABASE.md`, "Mainnet catalogue cutover").
- The builder reads the third-party registry only from the node's registry index, which the development profiles leave off, so `/create/collections` and every linked-collection route answer 503 "The third party registry is not available" on a default stack. To open them, stop the stack, set `"registry_index": true` in `.cache/dev/settings.json` and start it. The first walk took about 80 minutes on Amoy (from block 12,126,197); a mainnet walk is not measured. The routes answer 503 until it publishes, and again if the setting is turned off.
- `testnet` (`FOUNDATION_DEV_PROFILE=testnet`) mirrors the Shop's catalogue and order book from Decentraland's testnet (.zone, Amoy and Sepolia) and settles on Amoy, for [`tooling/shop-trade-journey`](../tooling/shop-trade-journey/README.md). Start it in its own worktree: a stack holding data of another profile refuses to switch to it, and a testnet stack refuses `trades-snapshot`. Credits settle through dcl-one's own CreditsManager on Amoy with mock card top-ups (the Shop refuses the shared upstream one); the stack signs them only when `.cache/dev/credits-signer.key` holds a key with that contract's signer role. Without `.cache/dev/relayer.key` the relay forwards to the .zone transactions API and refuses that manager itself (the published contract list doesn't carry it), so a credits purchase is a transaction the wallet pays gas for and in-app wallets can't buy with Credits on this profile. With a testnet-only key there, funded with Amoy POL, the relay admits the bundled list's `amoy` entry, which carries the manager, and the stack signs and pays every relayed transaction itself, on Amoy only (capped at 200 gwei per gas, and at 100 free calls a day: approvals, cancels, anything that is no sale or credits spend, except `createOrder` on the legacy Marketplace contracts, which it refuses). Elsewhere the key does little on Amoy, where the node knows no Decentraland MANA or store contracts: `/v1/payments/config` names it as `payTo` but answers disabled. Sales and credits purchases are bounded only per address, so a testnet stack refuses to start with a relayer key behind `FOUNDATION_DEV_PUBLIC_ORIGIN`: return it to loopback (`foundation-dev origin local`) or remove the key.
- Never delete `.cache/dev` to fix a migration failure.
- Keep `settings.json` with the database; without it startup refuses to create credentials.
- Use Linux for exact `en_US.utf8` collation comparisons.

## Production APIs in use

dcl-one still reads these Decentraland-operated services. Each row is temporary until its exit criteria are met. Hosts are `*.decentraland.org` unless a row says otherwise, and the repo records no upstream owner for any of them.

How the host is chosen:
- **Catalyst:** `NODE_POSTURE=mirror` expands every row of `services/catalyst/config/src/posture.rs` (`ROWS`) to its Decentraland host. `island` and `journey` leave them empty. The repo does not record which posture each deployment runs, so a "mirror" row is production traffic only where a deployment runs that posture. The `mirror` dev profile sets its own values through `tooling/dev.py` (`runtime_env()`). On mainnet it keeps the collections mirrors and all three subgraph URLs on, unlike the posture's defaults. The `offline` profile (used by CI's `dev-smoke.sh`) sets none.
- **Sites and the `/play` web host:** they reach the node through `CATALYST_URL` or the page origin, and the gateway serves the node's prefixes (`infra/gateway/routes.nix`, `root-aliases.nix`). Only the rows below leave that path.

Status values:
- **production:** deployed code calls the host by default;
- **mirror:** production under the mirror posture, and the dev `mirror` profile;
- **inactive by default:** production code that runs only when the named variable is set;
- **dev-only** and **CI-only:** what the names say.

| Entry | Where | Owner | Exit criteria |
| --- | --- | --- | --- |
| Content peers `peer`, `peer-eu1` (`/content`: `/snapshots`, `/pointer-changes`, `/entities/active`, `/contents/{hash}`). `SYNC_SOURCE` (`DCL_PEERS` in `posture.rs`), `READ_THROUGH_ENABLED`, `SYNC_FROM_DAO`. Status: mirror | `services/catalyst/content/src/sync/`, `content/src/read_through.rs` | `@decentraland/apis` | No target yet: this is how the local content area is filled |
| Chain RPC `rpc` (`/mainnet`, `/sepolia`, `/polygon`, `/amoy`, JSON-RPC). `ETH_RPC_URL`, `RPC_ENDPOINT_POLYGON`. When unset, defaults to `rpc.decentraland.org/<chain>?project=dcl-one` (`config/src/config.rs`, `default_rpc_urls`) under mirror or no posture. Status: production | `content/src/sync/worker.rs`, `content/src/validator/`, `land-authz/src/`, `shop/src/{evm,mana,market,coupons}/`, `builder/src/handlers/publication.rs`, `src/index.rs` | `@decentraland/apis` | No target yet |
| RPC relay upstreams `rpc` (`RPC_UPSTREAM_{MAINNET,ETHEREUM,SEPOLIA,POLYGON,MATIC,AMOY}`); the OpenSea resolver's RPC legs reuse them. Status: mirror | `src/ops/rpc/routes.rs`, `explore/src/opensea.rs` | `@decentraland/apis` | No target yet |
| Shop checkout RPC `rpc` (`/polygon`, `/mainnet`, `/amoy`, `/sepolia`). `DEFAULT_RPC`, overridden by `VITE_SHOP_RPC_*` (no deployment sets it), or in tests and local builds only by `window.__SHOP_CHAIN__.rpc` (`pageOverride` in `library/web-core/shop-chain-env.ts`). The market reader uses `rpc/amoy` only on Amoy. Status: production (browser) | `library/ui/apps/shop/checkout/chain/config.ts`, `chain/rpc.ts`, `checkout/lib/authorizations.ts`; `apps/sites/src/features/shop/market/lib/rpc.ts` | `@decentraland/web-applications` | Reads go through the node's relay (`${catalystBase()}/rpc/<network>`, as `library/ui/apps/shop/land/evm.ts` already does), served by `services/catalyst/src/ops/rpc/` |
| Feature flags `feature-flags` (`/dapps.json`, and `/builder.json` for the creators pages, Referer `FEATURE_FLAGS_ORIGIN`), read for the browser through `/internal/feature-flags`. Sites: `FEATURE_FLAGS_URL`, default `https://feature-flags.decentraland.org`. Shop browser fallback: `FLAGS_SERVICE`. Catalyst: `FF_URL`, `SHOP_FEATURE_FLAGS_URL` (mirror). Status: production | `apps/sites/src/data/lib/feature-flags.server.ts`, `auth/sign-in-flags.server.ts`; `library/shop/discovery/lib/rolloutFlags.ts`; `services/catalyst/social/src/communities/features.rs`, `shop/src/market/features.rs` | `@decentraland/web-applications`, `@decentraland/apis` | Sites and Shop read the node's `GET /feature-flags/<app>.json` (`services/catalyst/explore/src/api/feature_flags.rs`), which mirrors the document and applies local overrides |
| Explorer download counts (the `explorer-alpha-downloads.json` shape). Read only when the deployment sets `DOWNLOAD_COUNTS_URL`; a 2 s deadline, then the last total; with no total the home page shows "+400K". Status: production | `apps/sites/src/data/lib/download/counts.server.ts` | `@decentraland/web-applications` | No target yet |
| Places `places` (`/api/places`, `/api/worlds`). `PLACES_UPSTREAM_URL`, `WORLDS_UPSTREAM_URL`. Status: mirror | `services/catalyst/explore/src/places/mirror.rs` | `@decentraland/apis` | No target yet |
| Events `events` (`/api/events`, `/api/events/{id}`). `EVENTS_UPSTREAM_URL`. Status: mirror | `explore/src/events/mirror.rs` | `@decentraland/apis` | `EVENTS_MIRROR_ADOPT` adopts the mirrored rows as local once the old service stops ([explore API parity ADR](adr/2026-11-05-explore-api-parity-contract.md)) |
| Event posters `events-assets-099ac00` (`/poster/{file}`, `/poster-vertical/{file}`). `EVENTS_POSTER_UPSTREAM_URL`. Status: mirror | `explore/src/api/posters.rs` | `@decentraland/apis` | With a rewrite domain, event records use the node's `/events-assets-099ac00/poster/{file}` and `/events-assets-099ac00/poster-vertical/{file}` paths. A cache miss reads the poster from the upstream bucket. |
| Worlds content server `worlds-content-server` (`/index`, `/world/{name}/{about,scenes,permissions}`, content). `WORLDS_CONTENT_MIRROR_SOURCE`. Read-through only in dev. Status: mirror | `services/catalyst/worlds/src/mirror.rs`, `content/src/read_through.rs` | `@decentraland/apis` | No target yet |
| Communities `social-api` (`/v1/communities`), thumbnails from `assets-cdn`. `COMMUNITIES_UPSTREAM_URL`, `COMMUNITIES_MIRROR_THUMBNAIL_URL`, and the `catalyst communities mirror` CLI defaults (`src/main.rs`). Off in dev. Status: mirror | `services/catalyst/social/src/communities/mirror.rs` | `@decentraland/apis` | No target yet |
| Denylists `asset-bundle-registry` (`/denylist`, every 120 s) and `config` (`/denylist.json`). `DENYLIST_URLS`, `EXPLORER_DENYLIST_SOURCE_URL`, `DENY_LIST_URL` (comms; not set in dev). Status: mirror | `content/src/denylist.rs`, `explore/src/api/denylist.rs`, `comms/src/archipelago/mod.rs` | `@decentraland/apis` | No target yet |
| Explorer lists and flags: `dcl-lists` (`/pois`, `/banned-names`), `feature-flags` (`/explorer.json`). `EXPLORER_LISTS_SOURCE_URL`, `EXPLORER_FEATURE_FLAGS_SOURCE_URL`. Status: mirror | `explore/src/api/lists.rs`, `explore/src/api/feature_flags.rs` | `@decentraland/apis` | No target yet |
| Event Foundation names `feature-flags` (`/events.json`, every five minutes, Referer `https://decentraland.org`, optional `X-Address-Hash` from `EVENTS_FEATURE_FLAGS_USER_ID`). `EVENTS_FEATURE_FLAGS_URL`, independent of `EXPLORER_MIRRORS_ENABLED`. Status: mirror | `explore/src/api/feature_flags.rs` (`refresh_events`), `explore/src/events/foundation.rs` | `@decentraland/apis` | No target yet |
| Asset-bundle registry `asset-bundle-registry` (`/entities/{active,versions,status}`, `/worlds/{name}/manifest`, `/queues/status`). `EXPLORER_REGISTRY_SOURCE_URL`. Status: mirror | `explore/src/api/registry.rs` | `@decentraland/apis` | The local abgen runtime with native Registry state ([registry ADR](adr/2026-11-09-registry-local-catalyst.md)) |
| Asset-bundle CDN `ab-cdn` (`/{key}`). `ABGEN_UPSTREAM_AB_CDN`. Status: mirror | `explore/src/api/ab_cdn.rs` | `@decentraland/apis` | Empty: every object comes from this node's cache and abgen (`config/src/explore.rs`). `AB_CDN_STORE_ON_REQUEST=false`: requests store nothing, for when the conversion job is the only publisher |
| Satellite map JPEGs at `/satellite-maps/sections/{sx},{sy}/{version}/{level}/{x},{y}.jpg` and `/satellite-maps/manifest.json`. Status: locally published with upstream fallback | `explore/src/api/satellite_maps.rs` | `@decentraland/apis` | `SATELLITE_MAPS_PUBLISHED_DIR` serves retained Bevy captures and overlays local section versions on the manifest. With `AB_CDN_ENABLED` and `SATELLITE_MAPS_UPSTREAM_URL`, Catalyst also reads the upstream KTX2 tiles at their current section versions and caches converted JPEGs in `<AB_CDN_CACHE_DIR>/satellite-maps` under `SATELLITE_MAPS_CACHE_MAX_BYTES`. See [publisher setup](../infra/containers/README.md#genesis-city-satellite-images). |
| Imposter CDN `bevy-imposters.dclregenesislabs.xyz` (`/imposters/realms/{realm}/{level}/{x},{y}.{crc}.zip`). `BVIMPOSTERS_UPSTREAM_URL`, `BVIMPOSTERS_UPSTREAM_REALM`, `BVIMPOSTERS_REALMS`. Status: mirror | `explore/src/imposters/mod.rs` | `@decentraland/apis` | Temporary. Removed once bake-on-miss (`BVIMPOSTERS_BAKE_ENABLED`) runs with the `impost` renderer shipped in the node (#1711) |
| Marketplace trades `marketplace-api` (`/v1/trades`, `/v1/trades/{id}`). `TRADES_SYNC_UPSTREAM_URL`. Status: mirror | `services/catalyst/shop/src/market/trades.rs` | `@decentraland/apis` | The node becomes the system of record for trades and `TRADES_SYNC_UPSTREAM_URL` is blanked ([trades and relay cutover](#trades-and-relay-cutover)) |
| Creator coupons `marketplace-api` (`/v3/catalog/unified?discounted=true&listingType=primary`: the coupons its discounted listings carry). `COUPONS_SYNC_UPSTREAM_URL`, the API's base (the path is appended), e.g. `https://marketplace-api.decentraland.org`; the import also needs `DATA_WRITES_ENABLED` and a `TRADE_RPC_URLS` entry for the coupon's chain. Each coupon is verified as `POST /v1/coupons` verifies one before it is stored, and only what its signature covers is stored. Status: opt-in, no posture or dev profile sets it | `services/catalyst/shop/src/coupons/sync.rs` | `@decentraland/apis` | Creators sign their coupons on this node and `COUPONS_SYNC_UPSTREAM_URL` is blanked |
| Meta-transaction relay forward `transactions-api` (`/v1/transactions`), used when the relay has no signer of its own. `TRANSACTIONS_UPSTREAM_URL`; a Polygon mainnet relay (`COLLECTIONS_CHAIN_ID=137`) refuses to start with it. The `testnet` dev profile sets it. Status: testnet only | `services/catalyst/shop/src/evm/` | `@decentraland/apis` | Mainnet relays sign with their own relayer ([trades and relay cutover](#trades-and-relay-cutover)); the testnet profile forwards until the testnet API retires |
| Subgraphs `subgraph` (`collections-ethereum-mainnet`, `collections-matic-mainnet`, `marketplace`, `tpr-matic-mainnet`). `ETH_COLLECTIONS_SUBGRAPH_URL`, `MATIC_COLLECTIONS_SUBGRAPH_URL`, `MARKETPLACE_SUBGRAPH_URL`, `THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL` (not set in dev). The mainnet mirror posture leaves `MARKETPLACE_SUBGRAPH_URL` unset and keeps the two collections subgraphs for the lambdas catalogue's fallback; testnets keep all of them; each stays a settable fallback. Status: mirror | `chain-index/src/graph.rs` | `@decentraland/apis` | LAND permissions read the land-authz index alone (no land-manager subgraph); LAND listings read the marketplace indexes once they are published (`config/src/shop.rs`); DCL NAMEs read the nft index on a node that walks it (`chain-index/src/names.rs`); the catalogue reads the collections index on the node's Polygon chain (mainnet or Amoy) and on Ethereum mainnet, the curation committee and queue read the node's committee and collections indexes (`builder/src/committee.rs`, `builder/src/onchain.rs`; `MARKETPLACE_COMMITTEE_INDEX_ENABLED` is on unless turned off, and off under the `island` and `journey` postures), and the Builder reads no subgraph: the third-party registry comes from the node's registry index on every chain (`builder/src/third_parties.rs`) and the rarities from the rarities-with-oracle contract (`builder/src/rarities.rs`) |
| Third Party Registry (the node's Polygon chain). `MARKETPLACE_THIRD_PARTY_REGISTRY_INDEX_ENABLED` is on under the mirror posture. | `shop/src/market/third_party_registry.rs`, `shop/src/market/third_party.rs` | `@decentraland/apis`, `/create` | The local index supplies approved providers and on-chain slot counts to every provider route, to the third-party wearables of a holder and to the Builder, on whichever Polygon chain the node indexes; they read no registry subgraph and answer 503 while the index has no current publication. Builder still accounts for pending item reservations. |
| NFT worker `nfts` (`/wallets/{owner}/networks/{network}/nfts`). `NFT_WORKER_BASE_URL`; mirror refuses to start without it. Status: mirror | `shop/src/market/third_party.rs` | `@decentraland/apis` | No target yet. When it is unset, holdings are read over JSON-RPC |
| OpenSea fallback `opensea` (`/api/v2/chain/{chain}/contract/{contract}/nfts/{id}`). `OPENSEA_FALLBACK_URL`. Status: mirror | `explore/src/opensea.rs` | `@decentraland/apis` | No target yet |
| Profile images `profile-images` (`/entities/{entity}/{face,body}.png`). `PROFILE_IMAGES_ORIGIN_URL`, asked before the `catalyst profile-images` worker draws; with it set, the worker draws only the profiles no `SYNC_SOURCE` peer holds. Status: mirror | `social/src/profile_images/origin.rs` | `@decentraland/apis` | No target yet |
| Media convert remote sources: mirrored place and event images on the peers' `/content/contents/...`. `MEDIA_CONVERT_REMOTE_SOURCES`. Status: mirror | `social/src/media/` | `@decentraland/apis` | No target yet |
| Chat translation (`/translate`). `TRANSLATE_BACKEND_URL` names a standalone LibreTranslate-compatible engine only when an operator sets it; no posture supplies an address. Status: inactive by default | `services/catalyst/social/src/media/` | `@decentraland/apis` | Keep the engine separate from the node's translation hostname, including after a DNS cutover |
| Creators builder-api (browser) `builder-api` (`/v1/collections`, `/v1/items`, `/v1/curations`, `/v1/thirdParties`, `/v1/committee`, `/v1/rarities`, `/v1/storage/contents/{hash}`), signed with the visitor's identity. The node serving the page (`/builder-api/v1` on the page's node base: on localhost the dev server's proxy to the local node); on a Decentraland host, `BUILDER_SERVER_URL` in the creators environment files. The node's credits (`/credits`) are read from the page's own origin on every host, and a publication fee is offered in credits only where that origin's node also serves the builder: on a Decentraland host the drafts live in the environment's builder, which the node cannot co-sign a call for, so the fee is paid in MANA there. The `wearable-preview` iframe reads a published item's stored files itself; Chrome's Local Network Access blocks it from reaching a builder on this machine or a private address unless the page delegates the permission, so the iframe is given `local-network-access` (and `local-network`, `loopback-network`) only when the builder's host is local. Status: production (browser) | `apps/sites/src/data/lib/creators/builder/`, `config/env/` | `@decentraland/web-applications` | Each creators flow moves to the node's builder service (`services/catalyst/builder`) once it implements that flow's endpoints |
| Creators chain and relayer: `rpc` (`/polygon`, `/amoy`, `/mainnet`, `/sepolia`) and `transactions-api` (`/v1/transactions`, gasless writes for a wallet off Polygon and for email and social accounts). `RPC_URL`, `MATIC_RPC_URL`, `TRANSACTIONS_API_URL`. Status: production (browser) | `apps/sites/src/data/lib/creators/auth/`, `chain/` | `@decentraland/web-applications` | No target yet |
| Creators sales: `marketplace-api` (`/v1/trades`, `/v1/items`, `/v1/coupons`, `/v3/catalog/unified`). `MARKETPLACE_SERVER_URL`. Status: production (browser) | `apps/sites/src/data/lib/creators/` (`trades.ts`, `listings.ts`, `coupons.ts`) | `@decentraland/web-applications` | No target yet |
| Creators credits and the signing clock: the node's `/credits` (`/users/{address}/credits`, `/credits/packs`, `/credits/orders`, `/credits/authorize-publication`) and, for its clock, `/lambdas/status`: the node's own on its hosts, the environment peer's on a Decentraland host, since that is who checks the signature there. The fee's CreditsManager is the one the Shop settles through: the registry deployment of the network the creators environment names (`MATIC_CHAIN_ID`: Polygon on production and staging, Amoy on development), replaced by `VITE_SHOP_CREDITS_MANAGER` where the build names its own for the chain in `VITE_SHOP_CHAIN_ID` (`image-sites-polygon-credits`). A node whose `CREDITS_MANAGER_CONTRACT` is another one answers 503 and the fee is paid in MANA. A publication fee is offered in credits only off Decentraland's hosts, where the same node holds the draft. Status: served by the node | `apps/sites/src/data/lib/creators/` (`credits.ts`, `creditPacks.ts`, `auth/serverClock.ts`), `services/catalyst/shop/src/credits/` | `@decentraland/web-applications` | Done: `CREDITS_SERVER_URL` is gone; credits pay a publication once the node serving the page also serves its builder |
| Creators content, previews and friends: `peer` (`/lambdas/profiles`, `/lambdas/collections/wearables`, `POST /content/entities` for approved items), `wearable-preview` (the item preview iframe), `rpc-social-service-ea` (friends, WebSocket) and `cms-api` (the campaign tag hint). `PEER_URL`, `WEARABLE_PREVIEW_URL`, `SOCIAL_RPC_URL`, `CMS_API_URL`. Status: production (browser) | `apps/sites/src/data/lib/creators/` (`catalyst.ts`, `friends.ts`, `campaign.ts`), `features/creators/components/WearablePreview/` | `@decentraland/web-applications` | No target yet |
| Testnet upstreams: `contracts` (`/addresses.json`), `transactions-api.decentraland.zone` (`/v1/transactions`), and the `.zone` peer, marketplace and subgraphs of the `testnet` profile. Status: dev-only | `tooling/dev.py` (`testnet_env()`); `shop/src/evm/mod.rs`, `shop/src/evm/upstream.rs` | `@decentraland/infra`, `@decentraland/apis` | No target yet |
| `/play` HUD services (realm provider, peer, places, events, map, marketplace, social, notifications and the rest). The HUD defaults to this deployment's gateway (`GATEWAY_PREFIXES`). It reaches `.org` or `.zone` only on a Decentraland origin, with the trusted `?baseDomain=`, or without `__DCL_PUBLIC__` (standalone). Status: inactive by default | `apps/bevy-explorer/src/play/lib/baseDomain.ts` | `@decentraland/web-applications` | Already served by the gateway prefixes; the exit is removing the `.org`/`.zone` fallback |
| Scene editor host: `worlds-content-server`, comms gatekeeper, storage and multiplayer on `.org` or `.zone`, and `creators-data` (`/v2`). Offered only on loopback, or on Decentraland hosts with `editor-features=experimental`. Status: dev-only on dcl-one deployments | `library/explorer-core/features/editorHost/source.ts`, `editorHost/config.ts` | `@decentraland/web-applications` | No target yet. The node has `/worlds-content-server`, `/comms-gatekeeper` and `/world-storage`, but no document moves the editor host to them |
| `@dcl/sdk-commands`: `peer` and `peer.decentraland.zone` (`/lambdas/contracts/servers`, `/content/entities/active`, `POST /content/entities`), `feature-flags.decentraland.zone`, `rpc/mainnet`. `DCL_CATALYST` (default `https://peer.decentraland.org`), others hardcoded. Status: production (creator CLI) | `library/js-sdk-toolchain/packages/@dcl/sdk-commands/src/` | `@decentraland/infra` | `apps/dcl-scene-cli` replaces the package; no per-endpoint target |
| Bevy Explorer E2E against `decentraland.zone` and `peer.decentraland.zone`. `vars.DCL_E2E_BASE_DOMAIN`, `vars.DCL_E2E_REALM`. Runs on the `ci:e2e` label, nightly or by hand. Status: CI-only | `.github/workflows/bevy-explorer-e2e.yml`, `apps/bevy-explorer/e2e/driver/target.ts` | `@decentraland/client` | No target yet |
| Bevy Explorer loading-time check against the live web client: `decentraland.org` (`/play`) and `realm-provider-ea.decentraland.org` (`/main`). `DCL_E2E_WEB_URL`, `DCL_E2E_BASE_DOMAIN`, `DCL_E2E_REALM`. Runs three times a day or by hand while the `BEVY_EXPLORER_LOADING_TIME` repository variable is `true`, off by default. Status: CI-only | `.github/workflows/bevy-explorer-loading-time.yml`, `apps/bevy-explorer/e2e/scripts/loading-time.ts` | `@decentraland/client` | No target yet |
| Shop parity and trade journey harnesses: they record live traffic to the Shop's services and use `rpc` (`/mainnet`, `/amoy`, `/sepolia`). Run by hand; CI runs only their offline tests. Status: dev-only | `tooling/shop-parity/lib/services.mts`, `lib/session.mts`, `tooling/shop-trade-journey/lib/wallet.mts` | `@decentraland/web-applications` | No target yet |

Not listed: human links, canonical and sitemap URLs, URLs written into responses that the node does not fetch, mocks and fixtures, and third-party services (CoinGecko, publicnode, thirdweb, Segment and others).

### Trades and relay cutover

This is the order in which a production node stops relaying through transactions-server and stops reading trades from
marketplace-server. Step 1 is a precondition of step 2's deploy, and it must land before transactions-server retires.

1. Before deploying any build that carries the relay check, on a Polygon mainnet node (`COLLECTIONS_CHAIN_ID=137`):
   - provision the relay's own signer: `OZ_RELAYER_URL`, `OZ_RELAYER_ID` and `OZ_RELAYER_API_KEY`, or
     `META_TX_BROADCAST_ENABLED=true` with `RELAYER_PRIVATE_KEY_FILE` and `RPC_ENDPOINT_POLYGON`;
   - unset `TRANSACTIONS_UPSTREAM_URL`.

   The check runs at every start, whether or not the relay is used: a build that carries it refuses to start the
   whole node while the variable is set. From here on, the node pays the relayed gas. Set `RELAYER_MAX_FEE_PER_GAS_WEI`
   and `MAX_GAS_PRICE_ALLOWED_IN_WEI`, without which the direct signer is uncapped, and alert on the relayer
   account's balance. The relay first uses the enabled `dapps-max-gas-price-allowed` variant's wei
   payload (a decimal string) from Shop's live `SHOP_FEATURE_FLAGS_*` snapshot. When the
   flag is off or absent, the variant is not enabled, or the variant has no payload value, it uses
   `MAX_GAS_PRICE_ALLOWED_IN_WEI`. A present payload value that is not a wei amount refuses relay requests
   with 503. The snapshot's existing refresh, local override and stale-answer rules apply. The network-gas
   ceiling is separate from the direct signer's signed fee cap.

   Creator setup calls pass the network-gas ceiling: `createCollection` on the chain's CollectionManager
   naming its CollectionFactoryV3, MANA `approve` of that CollectionManager, and `setMinters` granting or revoking
   the CollectionStore minter permission on a catalogued collection running recorded collection code. Calls
   are recognized from the signed inner call on Polygon and Amoy; anything else keeps the ceiling. Signature
   verification, the contract allowlist, the wallet quota, simulation and the direct signer's fee cap
   (`RELAYER_MAX_FEE_PER_GAS_WEI`) still apply to them.

   Simulation uses the broadcaster captured for dispatch: the direct signer's address or the configured
   OZ relayer's address (`GET /api/v1/relayers/{id}`). The OZ address is cached for five minutes and
   concurrent requests share one read. A failed read reuses the last address read and is not repeated
   for five seconds; with no address ever read the request is refused before quota. Testnet upstream
   forwarding leaves broadcaster simulation to that server.

   Both relay mounts share one process-local limit of `RATE_LIMIT_MAX_REQUESTS` (30) requests per client in
   a fixed `RATE_LIMIT_WINDOW_MS` (60000) window; both must be positive integers. A refused request gets
   `Retry-After` in whole seconds, rounded up. IPv6 clients are grouped by /64. A client is a public socket
   peer, or the public `X-Real-IP` of a peer in `HTTP_TRUSTED_PROXY_CIDRS`. A request from an unlisted
   private or loopback peer, or one whose trusted proxy forwards no address or a private one, names no
   client and is not burst-limited; the first request without a distinct public client address logs one
   warning naming `HTTP_TRUSTED_PROXY_CIDRS`. Windows start when the relay state is created; replicas have
   independent limits. This is separate from the atomic per-wallet daily quota. Exhausted authenticated
   wallets are refused before gas reads and simulation, with the reservation still enforcing the quota
   under concurrency.

   A signature matching the preceding or following nonce is still refused with `code=invalid_transaction`
   and `reason=stale_meta_transaction_nonce`, plus decimal `expectedNonce` and `signedNonce`. Other invalid
   signatures receive no nonce-race reason. `not_sent=true` remains the retry-safety signal; a throttled
   named approval request omits it because that request's earlier relay outcome has not been read.
   See [relay metrics](../services/catalyst/docs/metrics/relay.md) for operational signals.


   Collection admission reads the dynamic `shop.collections` catalogue in Catalyst's PostgreSQL
   (`DATABASE_URL`). The collections index folds chain events into that catalogue; where the mirror owns
   it, the mirror refreshes it from the configured collections subgraph. Publication means the index has
   exposed a consistent processed snapshot, tracked in `shop.collection_projection` and `shop.chain_cursor`,
   not that the catalogue is a file or frozen. The relay checks this readiness, membership and recognized
   collection code; a new collection becomes eligible once the owning source has processed it. The separate
   configured contract-address list (`CONTRACT_ADDRESSES_URL` or the bundled JSON) is another admission path.
2. Deploy a build that stores each V3 trade's digest (`shop.trades.trade_digest`) and run `catalyst schema migrate`.
   Every route that lists, prices or reports trade status waits for the trade-events index to be current on both
   networks (`MARKETPLACE_TRADE_EVENTS_INDEX_ENABLED`).
3. Open local writes (`DATA_WRITES_ENABLED=true`). This is the node's data-plane write switch, not a trades switch.
   Besides the trades and coupons signed into the node, it opens the relay (`POST /v1/transactions`), NAME custody,
   rentals listings, the presence archive, lists and picks, cancellations, moderation, outfits and subscriptions. The trades mirror keeps copying marketplace-server's trades meanwhile, and a trade signed into
   either side is served.
4. Freeze marketplace-server's trade writes and record the moment as T (UTC). Point every client's `POST /v1/trades`
   at the node and stop marketplace-server from accepting new trades.
5. Run the final marketplace-server import (`tooling/migration`, step `trades`) after T. It promotes the mirrored
   copies to local authority and carries upstream's digests. Check T against it: `migrate.py status` shows a
   completed `trades` walk that started after T, and marketplace-server holds no trade created after T.
6. Blank `TRADES_SYNC_UPSTREAM_URL`. The node then reads its own trades only (local authority). A mirrored row the
   import did not promote counts only within the trades freshness budget.
7. Check the result:
   - `/v1/trades-mirror` records no new pass.
   - The trade-events index is current on both networks.
   - Digest coverage: count the V3 trades that still have no digest their signature recovers the signer over
     (`shop.trade_chain_state.digest_failed_at` set). These are left out of the listings. Compare the node's open
     listings with marketplace-server's at T. Those trades are the expected difference; they must be few and each
     one accounted for.

Rollback:

- **Before step 6:** set `DATA_WRITES_ENABLED=false`, which closes the relay and every other data-plane write too.
  Re-enable marketplace-server's trade writes, and point clients' `POST /v1/trades` back at it. The mirror never
  stopped, so every trade marketplace-server holds is still on the node. The reverse does not hold: trades signed
  into the node since step 3 exist only on the node, and their signatures stay valid on chain. List the node's own
  trades created since step 3 that marketplace-server does not hold (compare `hashed_signature`), then import them
  into marketplace-server or have their sellers cancel them.
- **After step 6:** do the same, and restore `TRADES_SYNC_UPSTREAM_URL`.
- **Step 1, on a Polygon mainnet node:** there is no rollback by environment variable. Restoring the forward means
  redeploying a build from before the relay check. A testnet relay can forward again by setting the variable.

## The web Explorer (`/play`)

`web-install` imports our verified Bevy web build (`/play/sites-play.json`):

```sh
gh auth login   # import CI artifacts, or build locally:
nix develop .#wasm --command make bevy-web && python3 tooling/fetch-play.py --from-build apps/bevy-explorer/dist/web
gh workflow run bevy-explorer-ci.yml --ref main   # no matching or expired artifact
```

See [production rules](../infra/containers/README.md#sites-explorer-build-input).
`/play` runs the movement scene the imported build carries (`/play/movement-scene/`), with no
fallback to the world: if the imported build has no `movement-scene/`, that path answers 404 and
the player cannot move. Import a current build again with either command above.
`/play/app.html?mock=1` runs the HUD without the WebGPU engine.

### A scene as its owner

Preview refuses the signed requests of the admin tools (Cast, Stream, admins and bans). To try them,
publish the scene to the stack as the personal world of a throwaway owner and enter it in `/play`:

1. Start the stack with `FOUNDATION_DEV_PROFILE=offline`, set `"personal_worlds": 5` in
   `.cache/dev/settings.json`, then `foundation-dev down` and `up`.
2. Import a web build of this checkout, as above, so `/play` runs the engine under test.
3. Build the scene (`npm install`, `npx sdk-commands build`, or a flag below) and publish it:

```sh
pnpm --dir apps/sites drive:scene-world --scene <scene folder> [--checkout-sdk | --checkout-builder] [--drive < commands.txt]
```

Without a flag the command publishes the bundle already in the scene folder.
`--checkout-sdk` builds a copy under `.cache/dev/scene-world/` with `library/js-sdk-toolchain`'s
packages (`make install build` there first) and the scene's own `npx sdk-commands build`.
`--checkout-builder` builds that copy with this checkout's `dcl-scene-cli` instead (`cargo build
--release --locked -p dcl-scene-cli` in `services/catalyst`, then `init --node-modules-only` when the
copy's vendored packages are missing or out of date, and `build --built-in`), and prints which binary
built it; use it to try a change to `apps/dcl-scene-cli`, `library/dcl-scene-build` or
`library/dcl-scene-authoring` in the game. `DCL_SCENE_CLI` names another binary, which may predate
the checkout; a `dcl-scene-cli` on the PATH is never used. A scene without `@dcl/sdk-commands` or
`@dcl/hashing` in its `node_modules` is then published with the checkout's, built by `make install
build` in `library/js-sdk-toolchain`. The two flags exclude each other. The owner's key stays in
`.cache/dev/scene-owner.json` for a week. The command waits until the gatekeeper names the owner an admin and prints the world and
its `/play` URL. A page opened before a new deploy keeps the old scene id, which the admin check
refuses, so open a new one. `--drive` opens that URL in Chrome through
`local-harness/web-driver`, signs in as the owner with `/hud_login` and runs the commands on stdin:
console commands (`/click_at`, `/media_state`), `sleep <seconds>`, `screenshot <file>` and `log`, one
JSON line each. A scene's video host must be in its `scene.json` `allowedMediaHostnames`.

## Serving over HTTPS

The stack listens on loopback and advertises loopback. To reach it as other
browsers and the native Explorer do, put a TLS front on its own origin:

```sh
FOUNDATION_DEV_PUBLIC_ORIGIN=https://dev.example.test:5443 \
FOUNDATION_DEV_TLS_CERT=~/certs/dev.example.test.pem FOUNDATION_DEV_TLS_KEY=~/certs/dev.example.test-key.pem \
foundation-dev up        # first startup; later: foundation-dev origin … while stopped
```

The front terminates TLS on the origin's port and forwards, with WebSocket
upgrades: `/ws` to the API (+0), `/rtc` to LiveKit (+4), everything else to
Sites (+2), whose dev server proxies the API routes and serves `/play`. The
realm then advertises the origin (`PUBLIC_URL`, the comms adapter, LiveKit's
client URL), and Vite accepts the origin's host and its subdomains. Pulse's WebTransport is UDP,
which the front cannot carry: the web Explorer dials the page's host on the
origin's port (7743 when the origin names none), so Pulse listens there on every
interface, presenting the given certificate and key (mkcert, or the front's
own). Without them it presents its self-signed certificate for the host, and
`status` prints the Chrome flags. Native clients (the desktop Explorer, the Unity
client) dial ENet on UDP 7777 of `pulse-server.<base domain>`, so Pulse also
listens there on every interface; point that name at the machine. `pulse_enet_port`
in the settings moves it for a second stack on the machine. `foundation-dev env` adds
`FOUNDATION_DEV_PUBLIC_URL`. The API trusts the forwarded client address and
`x-original-path` from the front, its loopback peer (`HTTP_TRUSTED_PROXY_CIDRS`, see
[the gateway](../infra/gateway/README.md)), so the `/contents` rate limit, the
transaction relay's burst limit and the deploy and referral quotas count per client; a front that drops
`X-Forwarded-For` leaves every client sharing one bucket.

## Validation

```sh
nix develop --command bash tooling/dev-smoke.sh
nix develop --command bash tooling/dev-test.sh [rust|e2e]   # rust: PostgreSQL only
```

Run both in a fresh checkout. `python3 tooling/ci-local.py run [REV]` checks a commit
(default `HEAD`) locally, with the checks its changes since `origin/main` select (images
need Linux or `CI_LOCAL_IMAGES=1`).

`python3 tooling/ci-local.py install` makes ci-local's pre-commit and pre-push checks the
git hooks of every worktree. Each run uses the `tooling/ci-local.py` its worktree has checked
out, so a commit or push on another branch, a fork's included, runs that branch's version.
pre-push also builds and runs the code of each commit it pushes, refs you never checked out
included, so review a fork's commits before you push them, or push with `CI_LOCAL_SKIP=1`.
`CI_LOCAL_SKIP=1` skips the checks; a push then still uploads its Git LFS objects, which
`--no-verify` skips too. Afterwards `git lfs install` stops at the existing pre-push, so the
README's `git lfs install --local && git lfs pull` never pulls: run `git lfs pull` on its
own, and avoid `git lfs update --force`, which puts back the plain LFS hook. To uninstall,
delete `.git/hooks/pre-commit` and `.git/hooks/pre-push`, then run `git lfs update`.

CI runs the Rust suites in `nix develop .#ci`: the toolchain, the services the tests
start and the build tools, without the web and media tools.

The `tooling/tests` suite runs in its own job, Tooling tests, beside smoke. It needs
only the dev shell: its PostgreSQL tests start their own clusters with the shell's
binaries. It includes the workflow tests, so the CI gate requires it. The Changes job
also runs some of them on every pull request, because they read files outside the path
list of `development.yml`.

The Rust job sets `FOUNDATION_DEV_DISPOSABLE_POSTGRES=1`. A cluster that
`foundation-dev` initializes with it set runs without durability (`fsync`,
`synchronous_commit` and `full_page_writes` off, `wal_level=minimal`), because
every scratch database a test drops forces a checkpoint. The flag has no effect
on a cluster created without it, so it never weakens a stack that holds data.
Locally, set it only for a checkout whose `.cache/dev/postgres` does not exist yet.

The Rust tests run in three jobs that each compile the tests and run a third of
the test executables; on PRs they run on Linux (`CATALYST_TEST_SHARD=i/n` for
`tooling/catalyst-test.sh`). The provisioned Archipelago tests take a fixed
time, so only the shard that `CATALYST_TEST_PROVISIONED_SHARD` names runs them,
beside its test executables, since they mostly wait on timers; the step fails
when either fails. The other shards check that the tests are present. A run
that sets neither variable runs them. The doc-tests run only in the shard that
`CATALYST_TEST_DOC_SHARD` names, or in every shard without it. When the
dependency cache restores anything, from its exact key or a partial match, the
jobs compile through a compiler cache (`sccache` on the GitHub cache) that
holds what that entry does not: the results of the workspace crates, of
dependencies the entry lacks and of the separate `rusty_enet` workspace.
Without a restore, without the tool, or when its server
does not start, they compile as before. A PR that changes a build or dev-stack input gets a
notice to add the `ci:macos` label: Cargo manifests and lockfiles, build
scripts, toolchain files, `.cargo`, `library/vendor/rusty_enet`, Nix,
`infra/dev`, the Makefile, the dev tooling and
`.github/workflows/development.yml` (`tooling/dev-ci.py`). On `main`,
the Rust tests, smoke and the tooling tests run on macOS, and a new push does
not cancel a running Development run: it waits, replacing any run already
waiting, so each completed run tests every earlier commit and a macOS-only
failure shows up there. A PR labelled `ci:macos` runs them on macOS (label,
then push or reopen; re-running a job does not pick up a new label). A PR runs
the Rust tests only when it changes an input of the Rust job: a file on the
`RUST_INPUTS` list in `tooling/dev-ci.py` (the backend crates and the scene CLI
manifest, the library crates they compile, the schema, the protocol, the API
contract, the toolchain, the dev shell and the test tooling) or a path that a
Rust source names. A new input of the Rust job goes on that list and on the
path list of `development.yml` in the change that adds it; pushes to `main`
always run the Rust tests. The Rust tests run in three shards. Each shard sorts
the test binaries by source file and kind and cuts that list by the times
recorded in `tooling/catalyst-test-durations.tsv`, so the three take one list
on any runner (`tooling/catalyst-test.sh`): longest first, each binary goes to
the shard it lengthens least, with the `node_*` and `sockets_*` groups spread
across the shards, and each shard starts its longest binaries first. A binary
without a recorded time keeps its place in the byte-order cut (every third from
the shard's own). Refresh the times from a recent `main` run (the `finished in`
of each binary's summary line on Linux) when binaries are added or change much.
Two more labels work the same way: `ci:desktop` builds the Creator Hub desktop
app for macOS, Windows and Linux on a PR and attaches its test builds, and
`ci:linux` builds Linux alone. `release:creator-hub` is read after the merge:
the push to `main` publishes the Creator Hub installers as a pre-release only
when its PR has the label. A draft PR does not run the Explorer test suite and
the headless smoke test; they start when the PR is marked ready for review, or
on the next push with the `ci:engine` label (`tooling/bevy-ci.py`). A draft
still builds the web engine, because the smoke job and the images need it. The
run that starts when a draft is marked ready waits for a run of the same PR
that is still in progress, because the smoke job reads that run's web build.
Until the new run ends, the PR shows the two held jobs of the earlier run as
skipped, and the CI status comment says that a newer run of the commit has not
ended: merge after it ends. The smoke job restores the newest `main` build of
the API and gives each unchanged file the time it had in that build
(`tooling/cargo-mtimes.py`), so Cargo compiles only the crates that a changed
file reaches.

Linux jobs run on `ubuntu-26.04` unless they compile the explorer natively or test what
they compiled. Those run on `ubuntu-24.04`. The uuav runtime set is a Nix build, so its
libraries do not come from the runner image; its macOS leg runs on `macos-26`. The headless
server packages for Linux and the headless smoke test build on
`ubuntu-22.04` (ARM64 on `ubuntu-22.04-arm`), so those packages need glibc 2.35 or newer. macOS jobs run on `macos-15`,
Windows jobs on `windows-2025`; `xlarge` and `16core` where the explorer's test suite and
headless packages need them. The Creator Hub jobs that hold a write permission or a secret
keep `ubuntu-latest`, `macos-latest` and `windows-latest`. Its other Linux jobs run on
`ubuntu-26.04`, and its inspector end-to-end job runs on `ubuntu-24.04`.

## CI runners

A job that holds only read permissions and no secret resolves `runs-on` through a repository
variable `RUNNER_{OS}_{ARCH}_{VERSION}_{SIZE}` that falls back to the GitHub-hosted label
written next to it. Defaults are left out of the
name: ARCH for Windows (x86) and macOS (arm), while Linux always writes `X86` or `ARM`;
VERSION for Ubuntu 26.04, macOS 15 and Windows 2025; SIZE for the standard runner, otherwise
the label's own word (`16CORE`, `XLARGE`). So `ubuntu-26.04` is `RUNNER_LINUX_X86`,
`ubuntu-24.04-16core` is `RUNNER_LINUX_X86_UBUNTU_24_04_16CORE` and `macos-15-xlarge` is
`RUNNER_MACOS_XLARGE`. Unset, the job runs on the hosted label. Set to one of a fork's own
runner labels, every job of that class runs there with the same workflow files, so a fork
chooses per OS, architecture, version and size which jobs it hosts and which stay on GitHub.

Set a `RUNNER_*` variable only to a label whose runners serve one job and are then
discarded. This is a precondition, and the workflows do not check it. The jobs on the
variables run pull request code, a fork's included. The same jobs build what the publishing
jobs release: the web package, the headless packages and the explorer, gateway, APIs and
Sites images go to the package registry, the CDN and the image registry as the artifacts
and outputs of those jobs. A runner that keeps state from one job to the next lets a pull
request change what a later run on `main` publishes. Require approval for the workflow runs
of outside contributors too.

A job that holds a write permission, an `environment` or a secret never follows a variable:
it names its GitHub-hosted label, so its token and its secrets stay off the runners that the
variables name. A job with no permissions block counts as one that holds a write permission.
`tooling/tests/test_dev_workflow.py` fails on a job that breaks this rule.

A step that removes the SDK directories of the hosted image to free disk space runs only on a
GitHub-hosted runner (`runner.environment == 'github-hosted'`), and only when the free space is
below the limit that the step names: the delete takes one to two minutes.

`BEVY_E2E_WINDOWS_RUNNER` stays the separate switch for the GPU scenarios job, the one
privileged job on a variable because GitHub hosts no such machine; its runner must serve no
`RUNNER_*` label. Benchmark laptop registration and job scheduling belong to
`decentraland/performance-testing`. When remote benchmarking is enabled, dcl-one automatically submits eligible builds of PRs labelled `performance-suite` (a temporary limit, until the laptops can take every Explorer PR) through the
[GitHub App dispatcher](../.github/workflows/bevy-explorer-benchmark-dispatch.yml). The job that holds the UI library's Figma file key (`key-scan`
in `ui-library-key-scan.yml`) follows the same rule under its own check, the key reader
policy (`library/ui/figma/test/workflows.test.ts`).

| Variable | Hosted label | Jobs | Workflows |
| --- | --- | ---: | --- |
| `RUNNER_LINUX_X86_UBUNTU_22_04` | `ubuntu-22.04` | 1 | bevy-explorer-headless-build |
| `RUNNER_LINUX_X86_UBUNTU_22_04_16CORE` | `ubuntu-22.04-16core` | 1 | bevy-explorer-ci |
| `RUNNER_LINUX_X86_UBUNTU_24_04` | `ubuntu-24.04` | 4 | bevy-explorer-ci (2), bevy-explorer-scenes, creator-hub-e2e |
| `RUNNER_LINUX_X86_UBUNTU_24_04_16CORE` | `ubuntu-24.04-16core` | 3 | bevy-explorer-ci (3) |
| `RUNNER_LINUX_X86` | `ubuntu-26.04` | 57 | apis-sites-compile (2), apis-sites-images (4), bevy-explorer-ci (6), bevy-explorer-ci-status (3), bevy-explorer-e2e, bevy-explorer-headless, bevy-explorer-images (2), bevy-explorer-scenes, cast-presenter, creator-hub-asset-packs (2), creator-hub-build, creator-hub-ci, creator-hub-inspector, creator-hub-lint, creator-hub-tests, creator-hub-typechecking, development (7), gateway-images, message-router, multiplayer-images (2), protocol, rust-deps, scene-insights-images (2), scene-supervisor-images, sdk (3), sdk-release, social-captures, social-voice-release, structure (2), ui-library (3), uuav |
| `RUNNER_LINUX_ARM_UBUNTU_22_04` | `ubuntu-22.04-arm` | 1 | bevy-explorer-headless-build |
| `RUNNER_LINUX_ARM` | `ubuntu-26.04-arm` | 8 | apis-sites-compile, apis-sites-images, bevy-explorer-images, gateway-images, multiplayer-images, profile-images-images, scene-insights-images, scene-supervisor-images |
| `RUNNER_WINDOWS` | `windows-2025` | 2 | bevy-explorer-e2e, uuav |
| `RUNNER_WINDOWS_16CORE` | `windows-2025-16core` | 2 | bevy-explorer-ci, bevy-explorer-headless-build |
| `RUNNER_MACOS` | `macos-15` | 3 | development (3) |
| `RUNNER_MACOS_XLARGE` | `macos-15-xlarge` | 2 | bevy-explorer-ci, bevy-explorer-headless-build |

A runner named by a variable with an Ubuntu version in its name must run that version: the
explorer binaries built there need at least the glibc of the build host, so a newer host
raises the floor above 2.35 for the Linux headless package and above 2.39 for the binaries
built on Ubuntu 24.04.

```bash
gh variable set RUNNER_LINUX_X86 --body my-linux-runner
gh variable set RUNNER_LINUX_X86_UBUNTU_24_04 --body my-ubuntu-24-04-runner
```
