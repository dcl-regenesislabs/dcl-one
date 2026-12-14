// from: shop@2d3bf62:app/src/pages/Event.tsx (noindex is applied here);
//       marketplace@f3956826:webapp/src/components/Routes/Routes.tsx (`/campaign`), webapp/src/modules/event/actions.ts (FETCH_EVENT_REQUEST)
// Licence of the Marketplace parts: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.

import { useEffect, useMemo } from "react";
import { Navigate } from "react-router";

import { Button, Spinner } from "@dcl/one-ui";
import { campaignContracts, campaignItemIds } from "@shop/model/campaign";
import { SHOP_BASE } from "@shop/route-aliases";
import { t } from "@shop/discovery/intl";
import { CampaignHero, campaignLabel, useActiveCampaign, useCampaignLocale } from "../campaign";
import Items from "./Items";
import styles from "../campaign.module.css";

const SEO_FALLBACK_TITLE = "Browse Collectibles";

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

/**
 * The campaign's page: its banner (whose call to action leads here, so it shows none), then one grid of its collections'
 * items and its single items. Gone when shop-api answers that no campaign runs; a failed read offers to try again.
 */
export default function Event() {
  useNoindex();
  const { data: campaign, error, isFetching, refetch } = useActiveCampaign();
  const locale = useCampaignLocale();
  const contracts = useMemo(() => campaignContracts(campaign), [campaign]);
  const itemIds = useMemo(() => campaignItemIds(campaign), [campaign]);

  // Only a "none" read now sends the visitor away: a stale one (what a server that could not read the campaign leaves
  // the other pages, or an earlier visit) is read again first.
  if (campaign === null && !isFetching && !error) return <Navigate to={`${SHOP_BASE}/items`} replace />;
  if (campaign == null && error) {
    return (
      <div className="shop-page__error" role="alert" data-testid="event-error">
        <p>{t("event.loadError")}</p>
        <Button variant="secondary" size="sm" onClick={refetch}>
          {t("loadMore.retry")}
        </Button>
      </div>
    );
  }
  if (campaign == null) {
    return (
      <div className="page-loading" aria-busy="true" data-testid="event-loading" style={{ display: "grid", placeItems: "center", minHeight: "60vh" }}>
        <span style={{ marginTop: 14, display: "inline-flex" }}>
          <Spinner variant="light" label={t("event.loading")} />
        </span>
      </div>
    );
  }
  const name = campaignLabel(campaign, locale) ?? campaign.name;
  return (
    <>
      {/* `shop-campaign` stays as the hook items.css spaces the grid under. */}
      <div className={`${styles.campaign} shop-campaign`}>
        <CampaignHero campaign={campaign} locale={locale} withAction={false} />
      </div>
      {contracts.length > 0 || itemIds.length > 0 ? (
        <Items paginated={false} contracts={contracts} itemIds={itemIds} hideNames lockStatus="on_sale" seo={{ title: name || SEO_FALLBACK_TITLE }} />
      ) : null}
    </>
  );
}
