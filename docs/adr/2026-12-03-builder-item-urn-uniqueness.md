# ADR: The builder's own items decide a third-party item URN

- Status: Accepted
- Date: 2026-12-03

## Context

A third-party item URN is
`urn:decentraland:matic:collections-thirdparty:<provider>:<collection>:<item>`.
The builder has to keep two items from claiming the same one.

The provider segment is fixed by the on-chain third-party registry: only that
provider's managers create its collections and items, and the catalyst accepts
a third-party deployment only against the provider's committee-approved merkle
root (`content/src/validator/chain.rs`, `check_third_party_access`). Neither
the registry, which stores providers, managers, slots and one root and no
per-URN record, nor the catalyst, for which a deployment to an existing pointer
is an ordinary redeploy, refuses an existing URN. A collision can therefore
only happen inside one provider's own namespace.

Standard collection URNs carry the collection contract and the item id, so
they cannot collide at all.

## Decision

- **The builder's items are the authority.** A save refuses a third-party URN
  another item of the same provider holds, compared case-insensitively over
  `builder.items` joined to `builder.collections`. It reads no content table to
  decide, and never answers 503 for an unknown URN.
- **A collection URN keeps a rename apart.** A third-party collection's URN is
  unique among the builder's collections, and every item's URN is its
  collection's URN plus the item segment, so renaming a collection cannot move
  an item onto another item's URN. The rename reads no content table either.
- **Content is read to show state, never to decide.** An item body still reads
  the active wearable or emote entity at the item's URN for `in_catalyst`,
  approval and the proof hash, and a signer with no role reads an uncurated
  item of a published third-party collection only while an active entity holds
  its URN. A URN with no entity is simply not served, which is a refusal
  (403), never a 503.
- **No history replay.** The node runs no pass over its peers'
  `/pointer-changes` history to prove an item URN unused, and keeps no coverage
  record. Its content holds whatever its sync has reached.

## Consequences

- A builder node serves third-party item saves while it syncs, at its first
  boot and whatever its peers' history, with no `/pointer-changes` traffic and
  no deployment beyond what the sync already applies.
- Precondition: the third-party items of the legacy builder service are
  imported (`tooling/migration`) before this builder takes third-party writes.
  Until then a provider's managers can create one URN in both builders; at
  worst that provider's new item replaces one of its own wearables, after the
  committee approves the root containing it.
- The builder answers from its own database, so two builder nodes sharing one
  database agree, and nodes with separate databases do not.

## Alternatives

- Proving the URN unused by replaying every peer's whole wearable and emote
  history in recurring passes: it redeployed old items through the sync
  deployer, whose deleter `UPDATE` scans most of `content.deployments` for
  them. The statement outlived its timeout, so passes never converged and the
  database's I/O was starved while they ran. The proof it bought covers only
  the configured peers at the start of a pass, which the provider namespace and
  the committee's root review already cover.
- A unique index on `builder.items.urn_suffix`: the column also carries the
  standard collections' suffixes, and the refusal has to fold case and name the
  provider, so the save's own statement stays the check. The column keeps its
  partial index (`items_urn_idx`), which that statement reads.
