import Page from "@/features/shop/market/pages/Rankings";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.rankings";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("rankings", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("rankings");
export const headers = shopHeaders;

export default function ShopRankingsRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="everyone">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
