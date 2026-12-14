// The Shop's campaign as Sites draws it: the active campaign the server primed (pages.server.ts), its texts in the
// visitor's language with English behind, and its banner and items. Without an active campaign nothing of it shows.

import { useContext, type MouseEvent } from "react";
import { useNavigate } from "react-router";

import type { Campaign } from "@catalyst-api/market/Campaign";
import { CampaignBanner, SitesLocaleContext, useShopQuery, type CampaignBannerCta } from "@dcl/one-ui";
import { CAMPAIGN_KEYS, readActiveCampaign, readCampaignRail } from "@shop/discovery/campaign";
import { campaignArt, campaignText } from "@shop/model/campaign";
import { SHOP_BASE } from "@shop/route-aliases";

import { siteUrl } from "@/data/lib/catalyst/bases";
import { shopReads } from "@/data/lib/shop/reads";


/** The node keeps its answer for a minute; reading it more often shows nothing newer. */
const CAMPAIGN_STALE_MS = 60_000;

export const SHOP_EVENT_PATH = `${SHOP_BASE}/event`;

/** The active campaign: `data` is null when none runs, undefined until the first answer on a client navigation. */
export function useActiveCampaign() {
  return useShopQuery(CAMPAIGN_KEYS.active, (signal) => readActiveCampaign(shopReads(signal)), { staleMs: CAMPAIGN_STALE_MS });
}

export function useCampaignLocale(): string {
  return useContext(SitesLocaleContext)?.locale ?? "en";
}

/** The campaign's tab, rail and page title in `locale`, or null without a campaign. */
export function campaignLabel(campaign: Campaign | null | undefined, locale: string): string | null {
  return campaign ? campaignText(campaign.label, locale).trim() || null : null;
}

/** The campaign's rail on the overview: its single items, then its collections' newest. */
export function useCampaignRail(campaign: Campaign | null | undefined) {
  return useShopQuery(campaign ? CAMPAIGN_KEYS.rail(campaign) : null, (signal) => readCampaignRail(campaign!, shopReads(signal)), { staleMs: CAMPAIGN_STALE_MS });
}

/** Whether a click is a plain one the router may take: no modifier, the main button, not already handled. */
function plainClick(event: MouseEvent<HTMLElement>): boolean {
  return !event.defaultPrevented && event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}

/** The campaign's web banner, or null when the campaign has no art. `withAction` false leaves the call to action out (IAP). */
export function CampaignHero({ campaign, locale, withAction = true }: { campaign: Campaign; locale: string; withAction?: boolean }) {
  const navigate = useNavigate();
  const art = campaignArt(campaign, locale);
  const banner = campaign.banner;
  if (!art || !banner) return null;
  // The site's own public base on both sides, so the server's first paint and hydration name the same picture, never
  // the address only the server reaches the node at.
  const url = (hash: string) => siteUrl(`/shop-api/v1/campaign-images/${hash}`);
  const target = withAction ? banner.cta?.target : undefined;
  const label = banner.cta ? campaignText(banner.cta.label, locale) : "";
  const cta: CampaignBannerCta | undefined =
    target === "event"
      ? {
          label,
          href: SHOP_EVENT_PATH,
          onPress: (event) => {
            if (!plainClick(event)) return;
            event.preventDefault();
            navigate(SHOP_EVENT_PATH);
          },
        }
      : target && /^https:\/\//.test(target)
        ? { label, href: target, target: "_blank", rel: "noopener noreferrer" }
        : undefined;
  return (
    <CampaignBanner
      art={{ desktop: url(art.desktop), mobile: url(art.mobile) }}
      alt={campaignText(banner.alt, locale)}
      cta={cta}
      ctaSide={banner.ctaSide}
      background={banner.background ?? undefined}
    />
  );
}
