// The MANA a sale can pull from its buyer, as the node sizes the approval it quotes (`approval_amount` in
// services/catalyst/shop/src/mana/quote.rs): the sale's MANA for a MANA price. A USD-pegged price's MANA is fixed only
// when the marketplace reads its feed at settlement, so it gets upstream's 2% more (`usd_pegged_allowance`), floored; an
// amount whose 2% would not fit in 256 bits keeps its amount, as the node's does. Both are held to the same vectors,
// services/catalyst/tests/fixtures/shop/mana-allowance-vectors.json.

const MAX_UINT256 = (1n << 256n) - 1n;
/** How much more than its MANA a USD-pegged sale may pull, in percent: the buyer is told this same figure. */
export const USD_PEGGED_ALLOWANCE_BUFFER_PCT = 2n;

/** The allowance a sale of `amount` MANA (its quote, after any coupon) needs: more than it, for a USD-pegged price. */
export function manaAllowance(amount: bigint, usdPegged: boolean): bigint {
  if (!usdPegged) return amount;
  const scaled = amount * (100n + USD_PEGGED_ALLOWANCE_BUFFER_PCT);
  return scaled > MAX_UINT256 ? amount : scaled / 100n;
}
