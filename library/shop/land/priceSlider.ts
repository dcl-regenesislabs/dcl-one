// The LAND price filter's slider (Figma `filter-price` on the LAND browse: 0 to 4,000,000 MANA). LAND prices
// span tens to millions of MANA, so the handle walks a ladder of round amounts, denser at the low end. Each
// position has its own amount and an amount on the ladder maps back to its position, so a keyboard step
// always reaches the next amount.

export const LAND_PRICE_SLIDER_MAX = 4_000_000;

const MANTISSAS = [1, 1.2, 1.5, 2, 2.5, 3, 4, 5, 6, 7, 8, 9];

/**
 * 0, the whole amounts 1 to 9, then 10, 12, 15, 20, 25, 30, 40 … 90 for every power of ten, up to
 * `LAND_PRICE_SLIDER_MAX` (below 10 the fractional steps round onto whole MANA and drop out).
 */
export const LAND_PRICE_LADDER: readonly number[] = (() => {
  const ladder = [0];
  for (let unit = 1; unit <= LAND_PRICE_SLIDER_MAX; unit *= 10) {
    for (const m of MANTISSAS) {
      const amount = Math.round(m * unit);
      if (amount < LAND_PRICE_SLIDER_MAX && amount > ladder[ladder.length - 1]!) ladder.push(amount);
    }
  }
  ladder.push(LAND_PRICE_SLIDER_MAX);
  return ladder;
})();

/** The slider's last position. */
export const LAND_PRICE_SLIDER_STEPS = LAND_PRICE_LADDER.length - 1;

/** The MANA amount at a handle position, from 0 to `LAND_PRICE_SLIDER_STEPS`. */
export function landSliderPosToPrice(pos: number): number {
  const i = Math.max(0, Math.min(LAND_PRICE_SLIDER_STEPS, Math.round(pos)));
  return LAND_PRICE_LADDER[i]!;
}

/** The position of the ladder amount nearest to a MANA amount; an amount on the ladder gets its own position. */
export function landPriceToSliderPos(price: number): number {
  if (!(price > 0)) return 0;
  if (price >= LAND_PRICE_SLIDER_MAX) return LAND_PRICE_SLIDER_STEPS;
  let lo = 0;
  let hi = LAND_PRICE_SLIDER_STEPS;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (LAND_PRICE_LADDER[mid]! <= price) lo = mid;
    else hi = mid;
  }
  return price - LAND_PRICE_LADDER[lo]! <= LAND_PRICE_LADDER[hi]! - price ? lo : hi;
}
