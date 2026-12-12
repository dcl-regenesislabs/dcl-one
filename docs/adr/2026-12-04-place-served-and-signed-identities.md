# A derived place serves what its scene names, and only its signer holds authority

- Status: Accepted
- Date: 2026-12-04

## Context

A Genesis City place carries two public identities, `owner` and
`creator_address`. Places (`decentraland/places`) takes both from what the
scene writes: `owner` is the scene's `metadata.owner`, and `creator_address`
is the creator its `scene.json` names, else the entity metadata's `creator`.
Neither is checked against the wallet that signed the deployment, so any
deployer can name any wallet, and a scene that names none serves null.

A node that derives its catalogue from its own content
(`catalyst_explore::places::derive`) stored the address that signed the
deployment in both fields. That value is authenticated, but it is not what
clients of the places API expect: the cards, the owner filter and the creator
filter showed the deployer where Places shows the owner and the creator the
scene names.

The same stored value also decided two things that must not follow
scene-authored text: which curated place a new place inherits its highlight
and ranking from, and which address the removal feed records for a removed
place.

## Decision

A derived place has a served identity and a signed identity, stored apart.

- Served. `owner` is the owner the scene names, and `creator_address` (the
  column and the document's key) is the creator the scene names by the order
  above. A value that is missing, empty, blank or longer than 256 bytes names
  nobody, so one scene cannot reach the indexes' entry limit of about 2.7 KB;
  256 is a margin under it, not the limit. Where the scene
  names none, the place serves the address that signed the deployment,
  lowercased. A deployment with no signer on record serves null.
- Named. The document keeps what the scene names as `metadata_owner` and
  `metadata_creator`, null where it names none. They never receive the
  signer, so a reader can tell a named value from the signer standing in for
  it.
- Signed. The document records the address that signed the deployment,
  lowercased, as `deployer`. The derive pass is its only writer: the places
  mirror drops the key from an upstream document. No route serves the key and
  no filter reads it.

The signer is the only identity with authority over a derived place:

- a new place inherits the curation of the one curated place it overlaps
  only when the same signer deployed both, whatever creator either scene
  names;
- the removal feed (`explore.capture_place_removal`) and the gatekeeper's
  lookup of a removed place record the signer of a derived Genesis place,
  never the owner its scene names.

One function, `serve_identities`, applies the served rule on every path that
sets what a scene names: the derivation from the entity metadata, the reading
of a stored `scene.json`, and a pass that reuses a row's cached reading of
it.

Mirrored and imported places, and Worlds, are unchanged: they carry no
`deployer` key and keep the values their source gives them.

## Consequences

- A derived place whose scene names an owner and a creator serves those
  values and not its signer: the creator as the scene writes it, and the
  owner lowercased, as every place's `owner` is served.
- Where a scene names none, the served value differs from Places: Places
  serves null as `owner` or as `creator_address`, and a node serves the
  signer. The owner filter, the creator filter, `only_served_creator` and the
  text search find such a place under its signer. This difference is
  accepted.
- Pending: this consequence awaits the repository owner's confirmation; the
  rest of this record is accepted. The content check of the destinations
  feed asks for an owner or a named contact. Every derived place with a
  signer on record has an owner, so a node lists a place whose scene names
  neither, which Places leaves out.
- A scene can name any wallet. The tip screen of `apps/sites` shows the one
  place that serves a wallet as its `creator_address`
  (`only_served_creator`), so for a derived place the card a wallet's tip
  screen shows can be a place another deployer signed, and a second place
  naming the wallet leaves the screen without a card. Tips are unaffected:
  the recipient of a tip does not come from the places catalogue. Mirrored
  places already behave this way. The repository owner accepts this; a later
  change may key that lookup on the signer.
- Nothing that grants a right reads the served values of a Genesis place.
  Attaching a place to a community reads LAND ownership
  ([decision](2026-11-21-community-genesis-place-owner.md)), and a Genesis
  removal notice goes to the LAND owner of the base parcel, its permission
  holders and the place's admins.
- The derive pass recomputes every derived row on each pass, so a row
  written under the earlier rule takes the served values and the `deployer`
  key on the next pass, with no separate backfill. Until that pass, the
  removal feed records such a row's `owner`, which is its signer.
