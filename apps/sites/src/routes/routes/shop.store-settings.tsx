import Page from "@/features/shop/seller/pages/StoreSettings";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.store-settings";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("storeSettings", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("storeSettings");
export const headers = shopHeaders;

export default function ShopStoreSettingsRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
