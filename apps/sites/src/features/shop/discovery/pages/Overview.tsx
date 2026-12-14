// from: shop@2d3bf62:app/src/pages/Overview.tsx, app/src/pages/Overview.styles.ts;
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/`, the home page)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import { useEffect } from "react";
import { preload } from "react-dom";
import { Link, useHref, useLinkClickHandler } from "react-router";

import { Button, CreditsButton, ShopIndexNotice as IndexNotice, useShopQuery } from "@dcl/one-ui";
import { SHOP_BASE } from "@shop/route-aliases";
import heroDesktop from "../frames/assets/hero-credits-outfits.webp?url";
import heroMobile from "../frames/assets/hero-credits-mobile.webp?url";
import OverviewOutfitsRow from "./OverviewOutfitsRow";
import promoEmotes from "./assets/overview/promo-best-rated-emotes.webp?url";
import promoOutfits from "./assets/overview/promo-week-selected-outfits.webp?url";

import LivePromo from "../components/LivePromo";
import Rail from "../components/Rail";
import SuggestedForYouRow from "../components/SuggestedForYouRow";
import TopCreators from "../components/TopCreators";
import { indexUnavailable } from "@shop/discovery/freshness";
import { useMarketplace } from "@dcl/one-ui/apps/shop/capabilities";
import { listingTypeFor } from "@shop/market/access-rule";
import { isIapMode } from "@dcl/one-ui/apps/shop/iap";
import { useShopFlags } from "@dcl/one-ui/apps/shop/flags";
import { useListingsFreshness, useSeo } from "../catalogue-document";
import { t } from "@shop/discovery/intl";

import "./overview.css";
import { campaignArt } from "@shop/model/campaign";
import { CampaignHero, SHOP_EVENT_PATH, campaignLabel, useActiveCampaign, useCampaignLocale, useCampaignRail } from "../campaign";
import { shopReads } from "@/data/lib/shop/reads";
import { RAIL_KEYS, readDeals, readListings, readTrending } from "@shop/discovery/overviewRails";

const MIN_DEALS = 3;

function twoRows(s: string, words: number): string {
  if (s.includes("\n")) return s;
  const parts = s.split(" ");
  return parts.length > words ? `${parts.slice(0, words).join(" ")}\n${parts.slice(words).join(" ")}` : s;
}
const HOME_TITLE = "Decentraland Shop | Wearables & Emotes for Your Avatar";

function useHomeTitle() {
  useEffect(() => {
    if (typeof document === "undefined") return;
    const previous = document.title;
    document.title = HOME_TITLE;
    return () => {
      document.title = previous;
    };
  }, []);
}

function DefaultHero() {
  const iap = isIapMode();
  const creditsHref = useHref(`${SHOP_BASE}/credits`);
  const openCredits = useLinkClickHandler<HTMLAnchorElement>(`${SHOP_BASE}/credits`);
  preload(heroDesktop, { as: "image", fetchPriority: "high", media: "(min-width: 769px)" });
  preload(heroMobile, { as: "image", fetchPriority: "high", media: "(max-width: 768px)" });
  return (
    <section className="shop-overview__hero">
      <div className="shop-overview__hero-inner">
        <h1 data-testid="hero-title">{t("overview.heroTitle")}</h1>
        {iap ? null : (
          <CreditsButton href={creditsHref} onClick={openCredits} label={t("overview.heroCta")} data-testid="hero-credits-cta" />
        )}
      </div>
    </section>
  );
}

/**
 * The campaign's banner while one runs, the Shop's own hero otherwise. The server primes the campaign (an already stale
 * "none" when its read failed, so the browser asks again), so the first paint already draws a hero; until a client
 * navigation's first answer, the hero's box holds its size, empty, rather than drawing the Shop's hero and swapping it.
 */
function Hero() {
  const { data: campaign, error } = useActiveCampaign();
  const locale = useCampaignLocale();
  if (campaign === undefined && !error) return <section className="shop-overview__hero" data-state="pending" aria-busy="true" data-testid="hero-pending" />;
  if (!campaign || !campaignArt(campaign, locale)) return <DefaultHero />;
  return (
    <>
      <h1 className="u-sr-only">{campaignLabel(campaign, locale) ?? campaign.name}</h1>
      <div className="shop-overview__campaign" data-testid="hero-campaign">
        <CampaignHero campaign={campaign} locale={locale} withAction={!isIapMode()} />
      </div>
    </>
  );
}

function CampaignRail() {
  const { data: campaign } = useActiveCampaign();
  const locale = useCampaignLocale();
  const rail = useCampaignRail(campaign);
  const items = rail.data ?? [];
  const title = campaignLabel(campaign, locale);
  if (!campaign || !title || (!rail.isLoading && items.length === 0)) return null;
  return <Rail title={title} items={items} loading={rail.isLoading} source="campaign" viewAllTo={SHOP_EVENT_PATH} testId="campaign-rail" />;
}

export default function Overview() {
  useSeo({ title: null });
  useHomeTitle();
  const flags = useShopFlags();
  // Trending lists resales too only for a visitor who sees the Marketplace (market/access.tsx).
  const listingType = listingTypeFor(useMarketplace("mana"));

  const listings = useShopQuery(RAIL_KEYS.listings, (signal) => readListings(shopReads(signal)));
  // Widening to resales (a web3 visitor whose access resolves after hydration) keeps the primed rail until it lands.
  const trending = useShopQuery(RAIL_KEYS.trending(listingType), (signal) => readTrending(listingType, shopReads(signal)), {
    keepPrevious: listingType === undefined,
  });
  const deals = useShopQuery(flags.creatorSales ? RAIL_KEYS.deals : null, (signal) => readDeals(shopReads(signal)));

  const items = listings.data?.items ?? [];
  const trendingItems = trending.data ?? [];
  const dealItems = deals.data?.items ?? [];
  const unavailable = indexUnavailable(listings.error);
  const listingsFreshness = useListingsFreshness();

  return (
    <div className="shop-overview" data-testid="overview">
      <Hero />

      <CampaignRail />

      {dealItems.length >= MIN_DEALS ? <Rail title={t("overview.bestDeals")} items={dealItems} source="deals" viewAllTo={`${SHOP_BASE}/items?deals=true`} testId="best-deals-rail" /> : null}

      {trending.isLoading || trendingItems.length > 0 ? <Rail title={t("overview.trendingProducts")} items={trendingItems} loading={trending.isLoading} source="trending" viewAllTo={`${SHOP_BASE}/items`} testId="trending-rail" /> : null}

      <OverviewOutfitsRow />

      <SuggestedForYouRow />

      {unavailable ? (
        <IndexNotice freshness={unavailable} what={t("overview.newCreations")} onRetry={listings.refetch} />
      ) : listings.error ? (
        <div className="shop-overview__error" role="alert" data-testid="overview-error">
          <p>{t("overview.loadError")}</p>
          <Button variant="secondary" size="sm" onClick={listings.refetch}>
            {t("loadMore.retry")}
          </Button>
        </div>
      ) : listings.isLoading || items.length > 0 ? (
        <>
          <IndexNotice freshness={listings.data?.meta.freshness ?? listingsFreshness} what={t("overview.newCreations")} />
          <Rail title={t("overview.newCreations")} items={items.slice(0, 12)} loading={listings.isLoading} source="new_creations" viewAllTo={`${SHOP_BASE}/items`} />
          <div className="shop-overview__promos">
            <LivePromo
              to={`${SHOP_BASE}/items?category=emote`}
              urns={["urn:decentraland:matic:collections-v2:0x0c956c74518ed34afb7b137d9ddfdaea7ca13751:0", "urn:decentraland:matic:collections-v2:0xe9f388ae27c726c4772c85a194e9791b1a0a913c:0"]}
              title={twoRows(t("overview.expressWithStyle"), 1)}
              cta={t("overview.exploreEmotes")}
              ariaLabel={t("overview.promoEmotesAria")}
              fallback={promoEmotes}
              fallbackAlt={t("overview.promoEmotesAria")}
              testId="promo-emotes"
            />
            <LivePromo
              to={`${SHOP_BASE}/items?category=wearable`}
              urns={["urn:decentraland:matic:collections-v2:0x9620151fe5e1c8fd0638a4840cf5e63d19b09765:0", "urn:decentraland:matic:collections-v2:0x6c3ca91dbac390d60d4267fdcf48576f6c051dbe:0"]}
              title={twoRows(t("overview.findYourLook"), 2)}
              cta={t("overview.exploreWearables")}
              ariaLabel={t("overview.promoOutfitsAria")}
              fallback={promoOutfits}
              fallbackAlt={t("overview.promoOutfitsAria")}
              testId="promo-wearables"
            />
          </div>
        </>
      ) : (
        <div className="shop-overview__empty" data-testid="overview-empty">
          <h2>{t("overview.emptyTitle")}</h2>
          <p>{t("overview.emptyBody")}</p>
          <Link className="shop-overview__cta" to={`${SHOP_BASE}/items`}>
            {t("notFound.cta")}
          </Link>
        </div>
      )}

      <TopCreators />
    </div>
  );
}

