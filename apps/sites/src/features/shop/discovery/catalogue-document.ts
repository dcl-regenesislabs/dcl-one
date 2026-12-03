import { useEffect } from "react";
import { useShopQuery } from "@dcl/one-ui";
import { applyShopDocumentMeta, type ShopSeoOptions } from "@web-core/shop-document";
import { readMirrorFreshness, type IndexFreshness } from "@shop/discovery/freshness";
import { sitesShopClient } from "@/data/lib/auth/shop-client";

export function useSeo({ title, description, noindex, image }: ShopSeoOptions): void {
  useEffect(() => applyShopDocumentMeta({ title, description, noindex, image }), [title, description, noindex, image]);
}

export function useListingsFreshness(enabled = true): IndexFreshness | null {
  const { data } = useShopQuery(enabled ? ["trades-mirror"] : null, (signal) => sitesShopClient().market.tradesMirror(undefined, { signal }).then(readMirrorFreshness, () => null), {
    staleMs: 60_000,
  });
  return data ?? null;
}
