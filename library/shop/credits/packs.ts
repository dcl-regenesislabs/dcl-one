// from: shop@94584a5c:app/src/lib/payments.ts

import type { ShopClient } from "../api/shop";

export const USD_PER_CREDIT = 0.1;

export type CreditPack = {
  id: string;
  usd: number;
  credits: number;
  bestValue?: boolean;
  /** The catalogue's artwork (webp first), when it publishes one. */
  artUrl?: string;
};

/** Fallback only: checkout is always priced by the server from the pack id. Mirrors the server catalogue. */
export const CREDIT_PACKS: CreditPack[] = [
  { id: "pack_5", usd: 5.99, credits: 40 },
  { id: "pack_10", usd: 11.99, credits: 100, bestValue: true },
  { id: "pack_25", usd: 29.99, credits: 260 },
  { id: "pack_50", usd: 59.99, credits: 540 },
];

/**
 * The pack the Buy Credits page marks Recommended: the one the catalogue flags; with none flagged, the second in
 * order, as the bundled catalogue above and decentraland.org's live catalogue (pack_10) both recommend. A single
 * pack, flagged or not, is never marked: there is nothing to recommend it over.
 */
export function recommendedPackId(packs: CreditPack[]): string | null {
  if (packs.length < 2) return null;
  return (packs.find((p) => p.bestValue) ?? packs[1])?.id ?? null;
}

/** How many packs a no-funds picker offers in one row. */
export const MAX_OFFER_PACKS = 4;

/**
 * The bonus a pack carries over the ENTRY pack's rate (the only baseline the buyer can transact at);
 * null for the entry pack, a single-pack catalogue, or a pack that does not beat the entry rate.
 */
export function packBonus(pack: CreditPack, packs: CreditPack[]): { baseline: number; bonus: number } | null {
  const entry = packs.reduce<CreditPack | undefined>((cheapest, p) => (!cheapest || p.usd < cheapest.usd ? p : cheapest), undefined);
  if (!entry || entry.id === pack.id || !(entry.usd > 0)) return null;
  const baseline = Math.floor((entry.credits / entry.usd) * pack.usd);
  const bonus = pack.credits - baseline;
  return bonus > 0 ? { baseline, bonus } : null;
}

/**
 * Which packs a no-funds picker may offer. Every pack there promises that buying it FINISHES the
 * purchase, so one smaller than the shortfall is filtered out; when nothing covers it the whole list is
 * offered and `closesGap` says the recommendation is progress, not the answer.
 */
export function offerablePacks(packs: CreditPack[], shortfallCredits: number): { packs: CreditPack[]; recommended: CreditPack | null; closesGap: boolean } {
  const shortfall = Math.max(0, shortfallCredits);
  const covering = shortfall > 0 ? packs.filter((p) => p.credits >= shortfall) : packs;
  const closesGap = shortfall <= 0 || covering.length > 0;
  const offered = covering.length > 0 ? covering : packs;
  if (offered.length === 0) return { packs: offered, recommended: null, closesGap };
  const recommended = closesGap
    ? offered.reduce((best, p) => (p.credits < best.credits ? p : best))
    : offered.reduce((best, p) => (p.credits > best.credits ? p : best));
  return { packs: offered, recommended, closesGap };
}

type ServerCreditPack = { id: string; usd: number; credits: number; recommended?: boolean; order?: number; imageUrl?: string; imageUrlWebp?: string };

/** GET /shop-api/v1/packs, mapped onto CreditPack and ordered. */
export async function fetchCreditPacks(client: ShopClient, signal?: AbortSignal): Promise<CreditPack[]> {
  const body = (await client.packs.list<{ packs?: ServerCreditPack[] }>({ signal })) ?? {};
  const packs = Array.isArray(body.packs) ? body.packs : [];
  return packs
    .filter((p) => p && typeof p.id === "string" && Number.isFinite(p.usd) && Number.isFinite(p.credits))
    .slice()
    .sort((a, b) => (a.order ?? 0) - (b.order ?? 0))
    .map((p) => {
      const art = p.imageUrlWebp || p.imageUrl || undefined;
      return { id: p.id, usd: p.usd, credits: p.credits, ...(p.recommended ? { bestValue: true } : {}), ...(art ? { artUrl: art } : {}) };
    });
}

/** Credits for a USD amount at the spend peg (not the buy rate). */
export function creditsForUsd(usd: number): number {
  return Math.round(usd / USD_PER_CREDIT);
}

/** USD for an amount of credits at the spend peg. */
export function usdForCredits(credits: number): number {
  return Math.round(credits * USD_PER_CREDIT * 100) / 100;
}

export function getPack(packId: string, packs: CreditPack[] = CREDIT_PACKS): CreditPack | undefined {
  return packs.find((p) => p.id === packId);
}
