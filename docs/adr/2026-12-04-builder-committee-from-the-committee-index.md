# ADR: The builder reads the curation committee from the node's committee index

- Status: Accepted
- Date: 2026-12-04
- Amends: [The builder decides access in one module and reads the current committee](2026-11-19-builder-access-decisions.md)

## Context

The builder's committee is the set of wallets a committee-only decision
admits: curation assignments and verdicts, the committee's wider view of
published content, `GET /v1/committee` and the curation console's committee
list. [The access ADR](2026-11-19-builder-access-decisions.md) had it read
the accounts the Polygon collections subgraph marks `isCommitteeMember`,
kept by a single-flight cache.

That source has two costs the node can now avoid. The node cannot check
which chain a subgraph indexes, so a deployment pointed at the wrong
subgraph grants the wrong committee, and the builder cannot refuse it. And
a committee check a write repeats inside its own transaction, after the
write's row locks, was an HTTP call; backed by the pool it would hold a
connection and a row lock while waiting for another, so concurrent curation
writes starved the pool.

The shop walks the Committee contracts' `MemberSet` logs into
`shop.committee_event` with a `committee` cursor, on the Polygon chain the
node indexes, mainnet or Amoy. The cursor records the chain it is bound to
and the block it published, which the builder can check.

## Decision

The builder decides the committee from that index alone, by shared SQL on
the node's own database (`chain_index::committee_index`,
`builder/src/committee.rs`): the wallets whose newest `MemberSet` set them,
at the published block of the `committee` cursor bound to the chain
`builder::network` pairs with `ETH_NETWORK`. It reads no subgraph for the
committee; the collections subgraph settings stay for the rarities read.

A read-only decision takes the kept read, as it takes the registry's: one
read runs at a time, every decision waiting when it started shares it, and a
read that started up to 5 seconds before the decision answers it. A write
that decides again inside its own transaction reads the index on that
transaction's own connection (`committee::is_member_on`), so a caller that
holds a connection never waits for another.

An index with no current publication, one the readiness rule calls stale,
quarantined, diverged or partial, a cursor bound to another chain, a read
that fails or times out, or more than 1,000 members can't tell: every
decision the committee could change answers 503, and so do `GET
/v1/committee` and the console's committee list. The committee is never
read as empty.

`MARKETPLACE_COMMITTEE_INDEX_ENABLED` is on unless turned off, because a
node that serves the builder needs the walk. The `island` and `journey`
postures turn it off; a node under one of them answers 503 on every
committee decision until its operator turns it back on.

## Consequences

- A membership change counts for writes once the index has published it,
  and for reads at most 5 seconds later, instead of waiting for a subgraph
  to index it.
- A node whose committee index is bound to another chain than the builder
  serves answers 503 rather than granting a committee from the wrong chain.
- A node with a new database waits for the walk's first pass over the
  Committee contracts before it can answer any committee decision, and
  answers 503 meanwhile, as it already does for the third-party registry
  index.
- Concurrent curation writes no longer compete for a second pool connection
  while holding row locks.
- `GET /v1/committee` keeps its `{id, address}` shape, with the address as
  the id; the members come in address order.

## Alternatives considered

- **Keep the collections subgraph.** It would remain the last subgraph the
  builder reads for an access decision, and it leaves the wrong-chain
  grant the node cannot detect.
- **Admit only the configured admin addresses while the committee cannot be
  read.** It would refuse every member with a 403 as if nobody were on the
  committee while the source is down, and give the admin wallets a role the
  committee holds.
- **Read the index through the pool inside a write's transaction.** It is
  the starvation this change removes: a caller holding a connection and a
  row lock would wait for a second connection.
