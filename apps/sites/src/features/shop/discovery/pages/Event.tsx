// from: shop@2d3bf62:app/src/pages/Event.tsx (upstream also passes itemIds={campaign.items} and the
//       seo description; those wait on Items props — pending. noindex is applied here);
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/campaign`), webapp/src/modules/event/actions.ts (FETCH_EVENT_REQUEST)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { useEffect, useMemo } from "react";
import { Navigate } from "react-router";

import { Spinner, useShopQuery } from "@dcl/one-ui";
import { SHOP_BASE } from "@shop/route-aliases";
import CampaignBanner from "../components/CampaignBanner";
import { fetchCampaignContracts } from "../lib/campaign";
import { t } from "@shop/discovery/intl";
import { campaignHero, shopCampaignQuery, localized, toContentfulLocale } from "@web-core/shop-campaign";
import Items from "./Items";

const CAMPAIGN_BANNER_SLOT = "marketplaceCampaignCollectiblesBanner";
const SEO_FALLBACK_TITLE = "Browse Collectibles";

function useCampaignContracts(tags: string[], named: string[] = []): { contracts: string[] | undefined; isPending: boolean; error: unknown } {
  const key = tags.length ? ["campaign-contracts", ...tags] : null;
  const { data, isLoading, error } = useShopQuery(key, (signal) => fetchCampaignContracts(tags, signal), { staleMs: 5 * 60_000 });
  const contracts = useMemo(() => {
    if (tags.length === 0) return named.length ? [...new Set(named)] : [];
    return data ? [...new Set([...data, ...named])] : undefined;
  }, [tags.length, data, named]);
  return { contracts, isPending: !!key && isLoading, error };
}

function useNoindex(): void {
  useEffect(() => {
    if (typeof document === "undefined") return;
    const meta = document.createElement("meta");
    meta.name = "robots";
    meta.content = "noindex";
    document.head.appendChild(meta);
    return () => meta.remove();
  }, []);
}

export default function Event() {
  useNoindex();
  const { data: campaign, isLoading: campaignPending } = useShopQuery(...shopCampaignQuery);
  const { contracts, isPending: contractsPending } = useCampaignContracts(campaign?.tags ?? [], campaign?.collections);
  const gone = !campaignPending && !campaign?.mainTag;

  if (gone) return <Navigate to={`${SHOP_BASE}/items`} replace />;
  if (campaignPending || contractsPending || contracts === undefined) {
    return (
      <div className="page-loading" aria-busy="true" data-testid="event-loading" style={{ display: "grid", placeItems: "center", minHeight: "60vh" }}>
        <span style={{ marginTop: 14, display: "inline-flex" }}>
          <Spinner variant="light" label={t("event.loading")} />
        </span>
      </div>
    );
  }
  const name = localized(campaign?.tabName, toContentfulLocale("en")) ?? campaign?.name ?? "";
  return (
    <>
      <CampaignBanner banner={campaignHero(campaign ?? null, CAMPAIGN_BANNER_SLOT)} />
      <Items paginated={false} contracts={contracts} hideNames lockStatus="on_sale" seo={{ title: name || SEO_FALLBACK_TITLE }} />
    </>
  );
}
