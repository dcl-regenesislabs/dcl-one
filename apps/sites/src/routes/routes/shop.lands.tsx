import Page from "@/features/shop/land/LandsPage";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.lands";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("lands", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("lands");
export const headers = shopHeaders;

export default function ShopLandsRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="everyone">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
