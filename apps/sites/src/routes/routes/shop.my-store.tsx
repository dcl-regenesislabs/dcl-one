import Page from "@/features/shop/seller/pages/MyStore";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.my-store";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("myStore", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("myStore");
export const headers = shopHeaders;

export default function ShopMyStoreRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
