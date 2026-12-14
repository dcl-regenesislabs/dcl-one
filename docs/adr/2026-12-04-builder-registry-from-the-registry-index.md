# ADR: The builder reads the third-party registry from the node's registry index

- Status: Accepted
- Date: 2026-12-04
- Amends: [The builder decides access in one module and reads the current committee](2026-11-19-builder-access-decisions.md),
  [Polygon third-party registry provider reads](2026-11-24-polygon-third-party-registry.md)

## Context

Every builder decision about a third-party collection needs the whole
third-party registry: each provider with its managers, merkle root, item
allowance, approval, kind and metadata. [The access
ADR](2026-11-19-builder-access-decisions.md) had the builder read it two
ways: the shop's published registry index on Polygon, and the registry
subgraph on Amoy, from `THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL` or the
builder's network's subgraph on Decentraland's subgraph worker.

The subgraph leg carries the cost the committee change already removed
elsewhere: the node cannot check which chain a subgraph indexes, so a
deployment pointed at the wrong registry subgraph hands the builder another
chain's providers and managers, and the builder cannot refuse it. It is
also a second reader of the same facts — a paged `thirdParties` walk and a
`receipts` query over HTTP — whose failures, ordering breaks and page
bounds the access rules have to describe separately from the index's.

The shop now walks the registry on whichever Polygon chain the node indexes,
mainnet or Amoy, so the index [the registry
ADR](2026-11-24-polygon-third-party-registry.md) describes answers on both.
Its cursor records the chain it is bound to and the block it published,
which the builder can check.

## Decision

The builder reads the registry from that index alone, on every chain, by
shared SQL on the node's own database (`chain_index::third_party_index`,
`builder/src/third_parties.rs`): the newest version of every provider at the
published block of the `third_party_registry` cursor bound to the chain
`builder::network` pairs with `ETH_NETWORK`. `approvalData`'s check for the
receipt of a collection's newest slot cheque reads the same index at the
same block (`third_party_index::receipts`). The builder reads no registry
subgraph on any chain, and each record still passes the shape rule of
`chain_index::third_parties`.

A write's decision, and every check a write repeats inside its transaction,
accepts only a read that started after the decision began. A read-only
decision also accepts a read that started up to 5 seconds before it
(`builder::kept`), so a page's concurrent reads share one registry read.

An index with no current publication, one the readiness rule calls stale,
quarantined, diverged or partial, a cursor bound to another chain, or a read
that fails can't tell: that answer lasts 30 seconds, and every decision,
listing and view that involves a third-party collection answers 503 until a
read succeeds. The registry is never read as empty.

The builder's registry-subgraph plumbing goes with the leg: `RawSettings`'
`third_party_registry_subgraph_url`, `Settings::default_registry_subgraph`,
`State::registry_subgraph`, `State::registry_indexed`, the network's default
registry subgraph URL and `sources_label`'s `registry_reader` field.
`chain_index::third_parties` keeps the provider record and its shape rule
and loses the subgraph walk and the receipt query.

## Consequences

- A manager the registry stops listing loses its writes once the index has
  published the change, and its reads at most 5 seconds later, instead of
  waiting for a subgraph to index it.
- A node whose registry index is bound to another chain than the builder
  serves answers 503 rather than granting providers from the wrong chain.
- A Sepolia node has no third-party decisions until its registry index has
  walked Amoy's registry whole and published, as a mainnet node already
  waits for its own.
- One source answers both the providers and the slot-cheque receipts, so a
  decision and the `approvalData` it hands back see the same block.
- `THIRD_PARTY_REGISTRY_L2_SUBGRAPH_URL` is no longer a builder setting; the
  shop's postures keep it.

## Alternatives considered

- **Keep the Amoy subgraph until its index is published.** It leaves the
  wrong-chain grant the node cannot detect, on the one network where
  operators point settings at the wrong chain most often, and keeps two
  readers of the same facts under different failure rules.
- **Fall back to the subgraph when the index can't tell.** A fallback that
  answers while the index is quarantined or diverged answers from a source
  the node cannot check at the moment it trusts its own least.
- **Serve the registry as empty while the index can't tell.** Every
  third-party collection would read as a provider nobody manages, which
  grants nothing but refuses its managers with a 403 instead of a 503.
