# A place takes its id from the deployment that creates it

- Status: Accepted
- Date: 2026-12-02

## Context

A place id is public: links, favorites, likes, scene storage and scene admin
grants are keyed by it. Places (`decentraland/places`) gave every new place a
random UUID, so a node that derives the catalogue from its own content could
not arrive at the same id and had to copy it from Places. A node gave a world
scene a random UUID, and gives a Genesis place the UUIDv5 of its base parcel.

A base parcel is not an identity. Places keeps a place through a redeployment
that moves its base over the same footprint, and gives a different scene on
the same parcels a new place.

## Decision

The rule that decides whether a deployment continues a place or creates one
stays as Places has it:

- Genesis: of the scenes the deployment replaced, the one on its base parcel,
  else the one with its exact footprint, is the same place. Any other
  deployment creates a place.
- World: a deployment whose footprint overlaps exactly one active scene of its
  world is that place. One overlapping none or several creates a place.

When the rule creates a place, its id is derived from the creating deployment,
the same in both services and with no shared state:

| Place | Id |
| --- | --- |
| Genesis | UUIDv5, URL namespace, of `<entity id>` |
| World scene | UUIDv5, URL namespace, of `<lowercase world name>:<entity id>` |

The entity id is used as the content server spells it: a `Qm…` id is
case-sensitive and is never folded. The world name is part of the seed because
one entity can be published to several worlds. Both codebases assert the same
vectors
(`catalyst_explore::places::place_id_tests::deployment_ids_match_the_vectors_shared_with_places`).

The rule is decided for both kinds of place. On a node the world part is in
effect: a new world scene identity takes the derived id. The Genesis part,
the continuation rule and the id, takes effect on a node with the change that
makes its Genesis derive pass use `deployment_place_id`; until then that
function is only defined and tested, and a node's derived Genesis rows keep
their base-parcel ids (`parcel_place_id`).

A place keeps its id for as long as the rule continues it. Ids that exist are
not rewritten: a place created under an earlier scheme keeps its id until the
rule creates a new place in its stead.

An id that is already on record is not given out again. The row holding a
derived id was created by the same deployment earlier, and what follows depends
on the row:

- It is retired (replaced, undeployed, moderated): a retired place is never
  bound to a deployment again, so the new place gets a random UUID.
- It is an active world scene place: world deployments are serialized per
  world, and a repeated delivery whose place still stands on its parcels
  updates that place. An active row holding the id is therefore the place
  after it moved to other parcels; the scene gets a random UUID.
- It is an active Genesis place in Places: nothing serializes Genesis
  deliveries there, so this is a repeated or concurrent delivery, and nothing
  is written. A node's Genesis derive pass runs once per catalogue and gives
  an id to one scene only.

A random id is the case in which the two services can disagree, and they then
reconcile as they do for the ids that predate this decision.

## Consequences

- A node and Places agree on the id of a place created after both adopt the
  rule, in either arrival order, and a deployment processed twice yields one
  place.
- The id is a function of the deployment that started the place, not of the
  scene standing there now. A service reproduces it only from the same
  starting point: a place that exists before a node starts deriving has to be
  imported with its id, and a node without the replaced deployments of a place
  derives the id of the oldest deployment it holds.
- Once the Genesis part is in effect, the id of a new Genesis place no longer
  names a parcel. Links under the base-parcel ids keep resolving to the place
  on that parcel (`parcel_place_id`).
- Scene admin grants, bans and scene storage of a Genesis scene stay keyed by
  the base parcel and are unaffected.
