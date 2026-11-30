import Page from "@/features/shop/market/pages/MyItems";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.my-items";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("myItems", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("myItems");
export const headers = shopHeaders;

export default function ShopMyItemsRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
