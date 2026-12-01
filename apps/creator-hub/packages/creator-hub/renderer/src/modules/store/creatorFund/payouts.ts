import type { CreatorFundPlace, Cycle } from '/shared/types/creator-fund';

export type PayoutStatus = 'processing' | 'paid' | 'not_eligible';

/** One in-program place of a closed cycle and what it was paid. */
export type PayoutPlace = {
  place: CreatorFundPlace;
  status: PayoutStatus;
  amount_usdc: number | null;
  tx_url: string | null;
};

/** A closed cycle's payout; `amount_usdc` is `null` until a place is paid, `tx_url` set when all share one. */
export type CyclePayout = {
  cycle: Cycle;
  status: PayoutStatus;
  amount_usdc: number | null;
  tx_url: string | null;
  places: PayoutPlace[];
};

/** A closed cycle whose places could not be read; it is retried on its own. */
export type UnloadedCycle = { cycle: Cycle; failed: true };

/** One row of the payouts table. */
export type PayoutRow = CyclePayout | UnloadedCycle;

const EXPLORER_HOSTS = new Set(['etherscan.io', 'polygonscan.com']);

const explorerUrl = (url: string | undefined): string | null => {
  if (!url || !URL.canParse(url)) return null;
  const { protocol, hostname, port, username, password, href } = new URL(url);
  const plain = !port && !username && !password;
  return protocol === 'https:' && plain && EXPLORER_HOSTS.has(hostname) ? href : null;
};

const placeStatus = (cycle: Cycle, place: CreatorFundPlace): PayoutStatus => {
  if (place.payout) return 'paid';
  return cycle.leaderboard_published_at ? 'not_eligible' : 'processing';
};

/**
 * A closed cycle's payout from its place cards: a place is paid once a payment is recorded, and
 * not eligible when the leaderboard, published after every payment, went out without one. A
 * transaction link is kept only when it is an https Etherscan or Polygonscan page.
 * @returns `null` when none of the places was in the program.
 */
export function cyclePayout(cycle: Cycle, cards: CreatorFundPlace[]): CyclePayout | null {
  const places = cards
    .filter(card => card.status === 'in_program')
    .map(card => ({
      place: card,
      status: placeStatus(cycle, card),
      amount_usdc: card.payout?.amount_usdc ?? null,
      tx_url: explorerUrl(card.payout?.tx_url),
    }));
  if (places.length === 0) return null;
  const statuses = new Set(places.map(entry => entry.status));
  const txUrls = new Set(
    places.filter(entry => entry.status === 'paid').map(entry => entry.tx_url),
  );
  const cents = places.reduce((sum, entry) => sum + Math.round((entry.amount_usdc ?? 0) * 100), 0);
  let status: PayoutStatus = 'not_eligible';
  if (statuses.has('processing')) status = 'processing';
  else if (statuses.has('paid')) status = 'paid';
  return {
    cycle,
    status,
    amount_usdc: statuses.has('paid') ? cents / 100 : null,
    tx_url: txUrls.size === 1 ? ([...txUrls][0] ?? null) : null,
    places,
  };
}
