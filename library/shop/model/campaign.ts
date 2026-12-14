import type { Campaign } from "@catalyst-api/market/Campaign";
import type { CampaignText } from "@catalyst-api/market/CampaignText";

const FALLBACK = "en";

/** The text in `locale`, else its English one (always present on the wire). */
export function campaignText(text: CampaignText | null | undefined, locale: string): string {
  if (!text) return "";
  return text[locale] ?? text[FALLBACK] ?? "";
}

export type CampaignArt = { desktop: string; mobile: string; inWorld: string };

/** The banner's image hashes in `locale` (else English), each slot falling back to the desktop art; null without a banner. */
export function campaignArt(campaign: Pick<Campaign, "banner"> | null | undefined, locale: string): CampaignArt | null {
  const images = campaign?.banner?.images;
  const art = images?.[locale] ?? images?.[FALLBACK];
  if (!art?.desktop) return null;
  return { desktop: art.desktop, mobile: art.mobile || art.desktop, inWorld: art.inWorld || art.desktop };
}

/** The campaign's own item ids, `<contract>-<itemId>`, as the catalogue names items. */
export function campaignItemIds(campaign: Pick<Campaign, "items"> | null | undefined): string[] {
  return [...new Set((campaign?.items ?? []).map((i) => `${i.contractAddress}-${i.itemId}`))];
}

/** At most this many contracts go into a catalogue query's string; shop-api allows 120 per tag and 16 tags. */
export const MAX_CAMPAIGN_CONTRACTS = 120;

/** The contracts of the collections the campaign's tags select, in shop-api's order, at most MAX_CAMPAIGN_CONTRACTS. */
export function campaignContracts(campaign: Pick<Campaign, "collections"> | null | undefined): string[] {
  return [...new Set((campaign?.collections ?? []).map((c) => c.contractAddress))].slice(0, MAX_CAMPAIGN_CONTRACTS);
}
