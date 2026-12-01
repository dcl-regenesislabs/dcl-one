// The Buy Credits panel's contract: what the host that draws it (the Sites /play web shell) shows in it, and what
// the buyer's actions call back. The panel is UI only; the host lists the packs, starts the payment and watches it.

/** A pack of Credits as the panel shows it: what the card pays and what the balance gains. */
export interface TopUpPack {
  id: string
  usd: number
  credits: number
  bestValue?: boolean
  /** The pack's picture, when the catalogue has one the host may draw. */
  artUrl?: string
}

export type CreditsTopUpView =
  | { step: 'loading' }
  /** `balance`: the buyer's whole Credits, null when it couldn't be read. */
  | { step: 'packs'; packs: TopUpPack[]; balance: number | null }
  | { step: 'packsFailed' }
  /** The payment page is being asked for. */
  | { step: 'creating'; pack: TopUpPack }
  /** The payment page is open in another tab; `url` opens it again. */
  | { step: 'waiting'; pack: TopUpPack; url?: string }
  /** The watch ran out with the order neither paid nor given up: a payment made later is still granted. */
  | { step: 'unsettled'; pack: TopUpPack }
  | { step: 'credited'; credits: number; balance: number | null; artUrl?: string }
  | { step: 'failed'; message: string; retry: boolean }

export interface CreditsTopUpHandlers {
  onClose(): void
  /** BUY on a pack. */
  onBuy?(packId: string): void
  onRetry?(): void
}

/** A pack's price as the card pays it: dollars, with cents only when it has them (5.99, then 10). */
export const packPrice = (usd: number): string => '$' + String(Number(usd.toFixed(2)))
