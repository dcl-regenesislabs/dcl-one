import Page from "@/features/shop/market/pages/Account";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.accounts.$address";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("account", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("account");
export const headers = shopHeaders;

export default function ShopAccountRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="everyone">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
