import Page from "@/features/shop/history/BuyStatusPage";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.token.$contractAddress.$tokenId_.buy.status";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("tokenBuyStatus", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("tokenBuyStatus");
export const headers = shopHeaders;

export default function ShopTokenBuyStatusRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
