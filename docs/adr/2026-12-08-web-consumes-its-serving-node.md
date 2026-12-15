# ADR: The web consumes the node that serves it

- Status: Accepted
- Date: 2026-12-08

## Context

Sites pages are served by a node on any domain. The Shop reads only that node
(`catalystBase()` in `library/web-core/catalyst/client.ts`: `window.__CATALYST_BASE__`,
else the page origin). `/create` instead chose its builder-api, meta-transaction
relay, catalyst peer, marketplace-api, token metadata base, signing clock and
publication payment by whether the page's host was a Decentraland domain, and its
chain environment by that domain's top-level label. A node serving a Decentraland
domain would then bypass itself for its own drafts, relay and credits.

The decision follows the Shop: `/create` consumes only the node serving the page.

## Decision

1. A page reaches backend services only under the base of the node that served
   it (`catalystUrl()` in `apps/sites/src/data/lib/catalyst/bases.ts`, the same
   contract as `catalystBase()`). No code branches on the host being a
   Decentraland domain.
2. `/create` reaches `/builder-api/v1`, `/transactions-api/v1`,
   `/marketplace-api`, `/credits`, `/content`, `/lambdas` (signing clock, base
   wearables, profiles, and the token metadata base under the `lambdas.publicUrl`
   the node publishes in `/about`) and `/social-rpc` on that base.
3. The chain environment is the node's network (`/about`
   `configurations.networkId`: 1 selects the production contracts, 11155111 the
   development ones). While it is unknown, signing is held. A local, private or
   single-label host picks the environment by hand (`?env=`, `VITE_CREATORS_ENV`).
4. Credits can pay a publication fee on every host; LAND and secondary sales
   stay MANA-only.
5. Links to the Shop, the account page, the download page and a curator's
   profile are paths of the serving site.
6. These stay external, each with its reason and exit:

| What | Why | Exit |
| --- | --- | --- |
| Chain reads (`RPC_URL`) | The node's relay (`/rpc/<network>`) does not yet admit every method `/create` sends | Reads move to the relay once it admits them |
| Wallet add-chain RPC (`MATIC_RPC_URL`, `wallet_addEthereumChain`) | The wallet stores the entry and sends transactions through it after the page is gone; the node's relay is read-only | None planned |
| Wearable preview iframe (`WEARABLE_PREVIEW_URL`) | The node does not serve the preview app | The node serves it |
| Campaign hint (`CMS_API_URL`, `CONTENTFUL_*`) | The node has no CMS; a failure hides the hint | The node's CMS |
| Desktop preview deep link (`dclenv`, `PREVIEW_WORLD`) | A client launch contract, not a web request; the desktop client reads the collection from its own environment's builder, not from this node | The desktop client takes a realm or node base |
| Docs, terms and content policy links | Plain links | Optional move to the site's own paths |

The `/play` HUD fallback in `library/explorer-core/lib/gateway.ts` is a
separate decision with its own exit in `docs/development.md`.

## Consequences

- Drafts live in the serving node's `builder.*` tables on every host. A node
  serves `/create` on a Decentraland domain only after the builder-server import
  (`tooling/migration/sources/builder-server/`) has run.
- The desktop "Preview in Explorer" reads the collection from its environment's
  builder (`dclenv`), so a draft that exists only on the serving node does not
  preview there until the desktop client takes a node base.
- Every unpublished file is read signed, never HTTP-cached, and shown as an
  object URL; drafts reach the preview iframe as blobs.
- A publication fee is offered in credits wherever the flag is on and the node's
  credits answer; MANA stays available to a web3 wallet. A node whose
  `CREDITS_MANAGER_CONTRACT` differs answers 503 and the fee falls back to MANA.
- Contract calls go through the node's relayer first; a web3 wallet is offered
  the contract's chain only when the relay proves it sent nothing. The relayer
  pays the gas of every creator write, so its budget and quotas cover them.
- `?env=` has no effect on a deployed host, and staging has no network id of its
  own: a mainnet node selects the production contracts.
- New standard collections name the node's `lambdas.publicUrl` as their token
  metadata base. On a node serving a Decentraland domain that address must be the
  one token metadata is expected at.
- Signed-request clock drift is measured against the node's `/lambdas/status`,
  the service that checks the signature.
- A curator's approval of a linked item always names its content hash.
- A 401 from the node means an unknown identity and stops the post-publication
  sync and the linked-items publish retry.
- The creators environment files hold no builder, peer, token metadata base,
  relay, marketplace, social RPC, Shop, account, site or download URL.

## Validation

- `apps/sites/src/data/lib/creators/config/servingNode.test.ts` fails if a
  creators environment file names one of those services or if `/create` code
  branches on a Decentraland host.
- `config/env.test.ts` and `routes/root.loader.test.ts` check that a Decentraland
  host follows its node's network like any other deployed host, and that a local
  name keeps `?env=`.
- The URL tests of the builder, relay, marketplace, catalyst, clock, credits,
  friends and Shop links check the serving node's paths.
