import Page from "@/features/shop/checkout/SettingsPage";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.settings";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("settings", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("settings");
export const headers = shopHeaders;

export default function ShopSettingsRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
