# ADR: The builder reads chain state from the node's collections index

- Status: Accepted
- Date: 2026-12-13
- Amends: [The builder derives a collection's chain state](2026-11-19-builder-derives-collection-chain-state.md)

## Context

[The chain-state ADR](2026-11-19-builder-derives-collection-chain-state.md)
has the builder derive a collection's published and approved state, owner,
managers and minters from the shop's Polygon catalogue on its node. That
ADR named the collections mirror as the catalogue's source. The mirror
walks the collections subgraph every `MARKETPLACE_MIRROR_INTERVAL_SECS`
(300). A chain change therefore reaches the builder up to 15 minutes later,
plus the subgraph's own lag.

The creator and curator flows wait on those changes. Each step below waits
until the node sees the chain change:

- after a publication, the collection enters the curators' queue;
- after a curator approves the items, the "Approving items" step ends;
- after a curator approves the collection, the "Enabling collection" step ends;
- after an ownership transfer, the new owner's rights apply.

On a node served by the mirror these waits measured 6 to 14 minutes. The
"Approving items" step gives up after 10 minutes, so an approval could fail
on timing alone. The legacy builder waits only for subgraph indexing.

The shop's collections index walks the collection factories' and
collections' logs over the node's Polygon RPC into the same catalogue
(`shop.collection_projection`, the `collections` cursor of
`shop.chain_cursor`). The catalogue's readiness rule
(`chain_index::catalogue`) names the source serving each network. Once the
operator hands `matic` to the index (`MARKETPLACE_COLLECTIONS_INDEX_OWNS`),
the builder reads and decides at the index's published fold
(`builder/src/chain_state.rs`).

## Decision

A node that serves the builder in production hands the Polygon catalogue to
the collections index. The `mirror` posture already does so by default: it
enables the walk, owns `matic` (and `ethereum` on mainnet) and pauses 30
seconds between passes. The collections mirror remains the source only for a
network the index does not own. There it keeps the lag the chain-state ADR
records.

The development profiles keep the mirror by default. On the `testnet`
profile, the index's first walk took about 3 hours of an awake machine on
Amoy; a fresh mainnet walk is not measured. A stack that needs production
timing opts in per database (`docs/development.md`, "Data profiles").

## Consequences

- **Lag.** Measured on 2026-12-13 on a `testnet` stack whose index owned
  Amoy and passed every 5 seconds: a MANA publication, an item approval and
  a collection approval reached the node 6 to 7 seconds after their block.
  An ownership transfer showed in the page in under 10 seconds. Under the
  `mirror` posture, add up to its 30-second pause between passes. The
  "Approving items" step's 10-minute limit is no longer reached on timing.
- **Freshness bound.** The builder keeps the 30-minute bound of the
  chain-state ADR. Under the index it dates both a row and an absence from
  the published fold (`folded_at`). An index that stops publishing turns
  writes into 503 after 30 minutes, as a stale mirror does.
- **Deployment.** The node's Polygon RPC (`TRADE_RPC_URLS`, else
  `RPC_ENDPOINT_POLYGON`) must serve the walk. Until the index's first
  publication, the builder keeps reading the mirror's last complete pass,
  and its writes answer 503 once that pass is more than 30 minutes old. A
  database with no complete pass, such as a new one under the `mirror`
  posture, which leaves the mirrors off, answers 503 on the builder's chain
  reads until then. Warm the walk on the index worker before handing it the
  network: `infra/containers/README.md` and `DATABASE.md` "Mainnet
  catalogue cutover" give the procedure.
- **Ownership is sticky.** Once the index owns a network, turning the walk
  off or dropping the network from the list leaves the database's ownership
  in place, and the catalogue stays at its last publication. Descriptive
  reads keep serving it; the builder's writes and access decisions, and the
  Shop's priced Polygon reads, answer 503 once it is more than 30 minutes
  old, until a hand-back. This applies to a development stack that opted
  in.
- **Development timing.** On a default development stack, chain changes
  still reach `/create` after the mirror's 5 to 15 minutes. Timing measured
  there does not predict production.

## Alternatives considered

- **Verify the mined transaction over RPC and record it.** This confirms
  only the node's own flows. An approval or transfer made outside the node
  would still wait for the mirror, and a second record could disagree with
  the catalogue.
- **Refresh one collection on demand.** A per-request subgraph or RPC read
  for one collection would bypass the readiness rule the shop and Social
  share, and would add an external call to the request path.
- **Read the contract live.** Every decision would depend on the RPC's
  availability and latency, the cost the chain-state ADR found in a
  per-decision RPC check.
- **Enable the index in the development profiles.** Every new development
  database would then pay the first walk before `/create` works. The
  default stays the mirror, with an opt-in.
