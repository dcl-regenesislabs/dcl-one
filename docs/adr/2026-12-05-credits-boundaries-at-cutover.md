# ADR: Credits boundaries at cutover

- Status: Accepted (in-app purchases: open, see below)
- Date: 2026-12-05

## Context

The node's Shop owns the credits wallet, its USD ledger, pack purchases,
studio budgets and the seasonal MANA goals (`services/catalyst/shop`). The
credits and shop data the node imports at cutover is listed step by step in
[`tooling/migration/sources/credits-server/MAPPING.md`](../../tooling/migration/sources/credits-server/MAPPING.md)
and
[`tooling/migration/sources/shop-server/MAPPING.md`](../../tooling/migration/sources/shop-server/MAPPING.md).
Apple in-app purchase records and treasury-routed seller proceeds have no
matching workflow in the node. Past seasons, goals and progress are excluded
from import even though seasonal runtime exists. Without a recorded decision, "not
migrated" in a mapping reads the same for an approved exclusion, a missing
integration and money that still needs an owner. This record separates them.

## Decision

### In-app purchases are unsupported, not out of scope

The node has no App Store integration. Any request to
`/shop-api/v1/iap/quote`, `/shop-api/v1/iap/register` or
`/shop-api/v1/iap/verify` answers `503` with `Retry-After: 60` and
`source: shop-credits-iap` (`shop::pending_router`), the envelope every
unwritten Shop route uses. The credits report accepts `iap` as a source filter
and matches no row.

At cutover, USD credits an Apple purchase granted import as ordinary ledger
grants and report as source `migrated`. Apple purchase records and account
tokens are not imported, so an Apple refund issued after cutover does not
reverse the credits it funded. MANA-denominated credits, including in-app
ones, stay outside the node as every MANA credit does: holders spend them on
chain until they expire.

This is the current state, not an accepted permanent scope. Whether the node
offers in-app purchases is undecided. Either outcome needs an owner in the
`shop` area of `ownership.json`:

- to restore them: quote, register and verify against the App Store, and a
  refund and revocation path that reverses the ledger grant;
- to retire them: the decision recorded here, the three routes removed from
  `shop::pending_router` with their clients, and a decision on Apple refunds
  of credits already imported.

Until one is recorded, the routes keep answering `503` and the absence is not
cited as approved scope.

### New secondary sales pay the seller in MANA

The payment rule refuses a credit spend on an existing token with
`secondaryCreditSpend` (`shop::policy`, `shop::guards`). A secondary sale is a
MANA trade between wallets, and the seller's proceeds are read from the
published sales index (`/v1/proceeds`, `currency: "MANA"`,
`settlement: "mana"`, `treasuryRouting: false`). The node runs no
proceeds-to-treasury flow and no consumer that turns treasury-held sale
proceeds into seller credits. The credits history's `earnings` block is
always empty.

Seller funds the previous service still holds are not discarded:

- USD sale proceeds and royalties already available at cutover import as
  ledger grants (source `migrated`).
- USD proceeds still on hold (an `available_at` in the future) are not
  imported while held. A later credits import run imports each once it is
  available, so that run has to keep happening until none is left on hold.
- The previous service's proceeds bookkeeping (`sale_proceeds`,
  `proceeds_cursor`, `proceeds_abandoned_fills`) and its treasury proceeds
  reconciliation snapshots have no target. Fills it had not yet credited,
  and the treasury MANA behind held or uncredited proceeds, need a
  reconciliation against the imported ledger and the treasury balance
  before the previous service and its treasury are retired.

That reconciliation has no implementation and no named owner yet. It belongs
to the `shop` area. A successful import alone does not settle it.

### Past seasons are not migrated

The product owner decided not to migrate past seasons, goals, season-goal
assignments or per-wallet progress. The node starts with no active season and
no seeded financial balance: a season exists once it is added to
`credits.seasons` and `credits.season_goals`, and `shop::credits::goals` runs it. The seasonal
runtime stays: the photo, log-in, visit-location and visit-event-and-stay
goals, claims, signed MANA grants and reminders.

Money is kept apart from that history:

- Eligible, available USD credits import through the ledger step, whatever
  goal or grant created them. Held proceeds and unresolved obligations follow
  the reconciliation requirements above; dropping season history does not
  authorize dropping money.
- MANA goal credits the previous service signed stay spendable on chain until
  their expiry and are not counted in any node balance, so they cannot be
  spent twice.
- A wallet's progress toward a past goal that had not produced a credit is
  dropped with the season.

## Consequences

- A client that calls the in-app routes gets `503`, and Apple refunds after
  cutover need manual handling until an owner decides the integration.
- Retiring the previous treasury or credits service waits for the proceeds
  reconciliation and for the last held proceeds to be imported.
- `/shop-api/v1/credit-program/seasons` lists only seasons the node holds;
  past seasons and their progress are not shown.
  `/shop-api/v2/credit-program/seasons` is still an unwritten route that
  answers `503`.
- Changing any of these boundaries updates this record and the matching
  `MAPPING.md` in the same change.
