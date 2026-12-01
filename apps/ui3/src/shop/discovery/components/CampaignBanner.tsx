// from: shop@2d3bf62:app/src/components/CampaignBanner/CampaignBanner.tsx, app/src/hooks/useCampaignHero.ts

import { campaignHero, type ContentfulLocale } from "@web-core/shop-campaign";
import { useCampaign } from "../hooks";

export function useCampaignHero(slot: string, locale: ContentfulLocale = "en-US") {
  const { campaign } = useCampaign();
  return campaignHero(campaign, slot, locale);
}
