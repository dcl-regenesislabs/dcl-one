import Page from "@/features/shop/market/pages/FavoriteList";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.my-favorites_.$listId";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("favoriteList", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("favoriteList");
export const headers = shopHeaders;

export default function ShopFavoriteListRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="everyone">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
