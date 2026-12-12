import Page from "@/features/shop/market/pages/TokenBid";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.item.$contractAddress.$itemId_.bid";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("itemBid", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("itemBid");
export const headers = shopHeaders;

export default function ShopItemBidRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="mana">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
