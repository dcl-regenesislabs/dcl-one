# Marketplace sales accounting

## Context

A marketplace transaction can fill several orders, redirect payments, or exchange several assets for one amount. A collection store emits an issue for each minted NFT and a purchase event listing its line prices. A block reorganization can remove a sale and replace it with a sale for a different account, item or day.

## Decision

The shop records one execution at the venue event and keeps its asset and payment legs in venue order. Store line prices come from the purchase event. Matching an issue supplies the minted token. A trade has a price when one NFT is exchanged for consideration entirely in the served chain's registered MANA. USD-pegged trades use the MANA amount realized at execution once the canonical receipt proves the transfer split. Credits purchases settle through MANA. Other ERC20 payments remain in the trade evidence and leave the assets unpriced. An order, bid or trade must name indexed NFT contracts on its network. Ethereum also accepts the LAND, Estate and NAME registries. The primary trade log retains executions with foreign assets. For a catalogue-only bundle with no per-asset price, the index keeps its ordered assets and consideration for reconciliation. Unpriced and foreign-asset trades stay outside public sale history, volume, counts, earnings, royalties and sold-at dates. Transfers retain their ordinary activity records. Store purchases provide separate line prices, so a verified line can settle alongside an unlisted line. NAME registration fees have a separate execution kind.

Amounts are integers in the payment token's base units. Receipt transfers and fee terms at the execution position determine payee roles. The payer, NFT beneficiary, asset seller and payment beneficiary occupy separate fields. Downstream accounting can distinguish an unknown split from a zero fee.

The trade, NFT and sales projections keep independent ownership of their logs. A per-network accounting fold identifies the common prefix covered by all three. Publication records its block hash, decoder version and source revisions. A source repair can change a revision at the same height. A fold locks and checks all three input cursors before making its results visible. Readers check the publications for all requested networks in the transaction they use for the data.

A change to source history can retain an accounting prefix when its writer links the published and current input versions and identifies the canonical block preceding the changed range. Consecutive changes retain the earliest such boundary. Accounting verifies and consumes this evidence with its publication. An unexplained change of source identity requires replay from the network start.

## Consequences

Independent forward progress preserves a recent, proven prefix. A rewind, changed historical coverage or expired publication makes affected reads unavailable. Rollups group sales by network, currency and UTC day. A refold records the days of the executions it removes, rebuilds those days and updates the affected wallets’ totals.
