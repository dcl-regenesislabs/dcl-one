# ADR: Shop treasury operations and imported records

- Status: Accepted
- Date: 2026-12-05

## Context

The Shop in the `catalyst` binary serves the outfits, their thumbnails and the
"notify me when available" waitlist that the `shop-server` service served
(`services/catalyst/shop/src/outfits`, `services/catalyst/shop/src/subscriptions`).
The migration tool imports that service's database
(`tooling/migration/sources/shop-server/MAPPING.md`), including its treasury
ledger and refill intents.

The Shop schema (`schemas/30_shop.sql`) declares three treasury tables:

- `shop.treasury_ledger`: one row per money flow, with signed USDC and MANA
  deltas: card sales still held by the payment processor (`usdc_deposit`), USDC
  that arrived on chain (`usdc_settlement`), USDC spent for MANA sent to the
  CreditsManager (`refill`), MANA kept (`fee_retained`) and refunds or
  chargebacks recorded for audit (`withdrawal_recorded`);
- `shop.treasury_pending_refill`: one row per refill intent, a USDC to MANA
  swap followed by a transfer to the CreditsManager;
- `shop.treasury_drift_checks`: the ledger's expected balances compared with
  the balances on chain.

No Catalyst code writes or reads these tables. The only treasury code is
`services/catalyst/shop/src/treasury`:

- `GET /v1/payments/config`, `GET /v1/payments/nonce/{address}` and
  `GET /v1/payments/balance/{address}`, also at
  `/shop-api/v1/credit-topups/mana/{config,nonce,balance}`: the MANA top-up
  guidance a buyer's wallet needs;
- `POST /v1/payments/verify`: an administrator's check of a receipt for MANA
  sent to the relayer account. It reads the receipt and writes nothing.

The storage collector lists the refill transaction-hash columns as values that
are not blob keys (`services/catalyst/storage/src/gc.rs`). The credits daily
summary reads the CreditsManager's MANA balance
(`services/catalyst/shop/src/credits/daily_summary.rs`). Credit-funded broker purchases
spend MANA the relayer holds (`services/catalyst/shop/src/guards.rs`, `broker`).

## Decision

The current treasury scope of Catalyst is the four payment routes above. The
node does not run these treasury jobs:

- recording card sales, USDC settlements, refunds or chargebacks in
  `shop.treasury_ledger`;
- refills: it never swaps USDC for MANA and never sends MANA to the
  CreditsManager;
- drift checks: `shop.treasury_drift_checks` stays empty.

After an import, the treasury tables hold the imported history and nothing
more. This records the current state. It does not decide that these jobs stay
outside Catalyst. Adding them, or deciding to run them permanently outside
Catalyst, each needs its own ADR. That ADR covers who holds the swap and
transfer keys, how a refill recovers after a crash and what limits a refill.

### What the import does and does not do

Importing the ledger copies rows. It does not run what a row describes:

- A ledger row is a record of a flow that already happened. Copying a
  `refill` row sends no MANA. Copying a `usdc_deposit` row starts no USDC
  settlement.
- A refill intent that is not `settled` or `aborted` may already be on chain
  without its ledger row. `treasury_guard` refuses the whole treasury import
  while the source holds any such intent. Nothing in Catalyst finishes it.
- Settled and aborted intents are copied as they are. The node-only columns
  (nonces, signed transactions, `abort_reason`) stay NULL.
- The guard looks at the source once. It does not stop the source's writers.
  A ledger row the source writes after the import reaches Catalyst only if the
  step runs again.
- Outfit thumbnail bytes are copied separately from the SQL rows. Run
  `migrate.py blobs shop-server` to copy and verify the source database's
  pictures in the blob store and record them in `dcl_migration.blob_inventory`
  before importing the outfit steps. Keep storage GC off until the thumbnail
  rows are loaded. A missing or wrongly sized thumbnail stops its SQL batch.

Example: the source holds 1,200 `settled` intents, 3 `aborted` and 1
`swapped`. `run shop-server --step treasury_ledger --step treasury_pending_refill`
stops at `treasury_guard` and imports nothing. After the source's refill job
moves the last intent to `settled`, the same command imports all 1,204 intents
and their ledger rows. No transaction is sent.

## Consequences

Until Catalyst runs these jobs, or a later ADR places them elsewhere, the
deployment must:

1. Keep the CreditsManager supplied with MANA and the relayer account supplied
   with MANA and gas. Nothing in Catalyst refills them. The daily summary
   shows the CreditsManager's MANA balance once a day. Operators must also
   monitor the relayer's funds.
2. Reconcile card sales, USDC settlements, refunds and chargebacks outside
   Catalyst, from the payment processor and the chain. `shop.treasury_ledger`
   stops at the last import.
3. Compare treasury balances with expectations outside Catalyst. Nothing
   compares them in Catalyst.
4. At cutover: stop the source's refill job and wait until every refill intent
   is `settled` or `aborted`. Stop the source's writers. Then run the treasury
   steps as `tooling/migration/README.md` says. Copy the thumbnail blobs before
   `run shop-server`, with no storage GC between the copy and the run.
5. Not reuse imported refill rows as instructions. A `refill` ledger row or a
   settled intent is history, not work still to do.

`treasury_proceeds_reconciliation` is not imported, because Catalyst has no
table for it.

### Availability alerts and images at handover

The waitlist subscription and the queued email are different records. Import
carries whether the subscription is pending or already notified; it does not
carry an email waiting in the previous delivery queue. The node's first
availability observation is a baseline, and only a later unavailable-to-available
transition creates an alert.

For example, an item becomes available just before handover, but its email has
not been sent. Importing that pending subscription while the item is already
available does not send the missed email. Drain the previous delivery queue or
reconcile those unsent transitions before stopping it. Do not clear an imported
notified marker to force a send: that can duplicate an email already delivered.

Likewise, importing an outfit's thumbnail row does not copy its image bytes.
Run `migrate.py blobs shop-server` before the outfit steps to copy and verify
those bytes from the source database and record their inventory. Keep storage
GC off until the thumbnail rows are loaded, then run
`migrate.py blobs shop-server --verify` to check the stored pictures without a
source connection. A successful ledger import proves neither an email handover
nor an image transfer. These are separate cutover checks, as
`tooling/migration/sources/shop-server/MAPPING.md` describes.

### Readiness evidence

- `tooling/tests/test_migration.py` checks that `run all` excludes
  `shop-server`, that `run all --step treasury_ledger` refuses, and that
  selecting `treasury_ledger` runs `treasury_guard` first.
- No test runs the treasury load SQL against a database. The guard's refusal,
  the ledger's exact-landing checks and the refill intent upsert are not
  verified by a test.
- No deployment evidence shows a completed treasury import, or who keeps the
  CreditsManager funded after cutover. Both stay unverified until recorded.
