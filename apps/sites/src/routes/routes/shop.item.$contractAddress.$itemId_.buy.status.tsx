import Page from "@/features/shop/history/BuyStatusPage";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.item.$contractAddress.$itemId_.buy.status";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("itemBuyStatus", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("itemBuyStatus");
export const headers = shopHeaders;

export default function ShopItemBuyStatusRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
