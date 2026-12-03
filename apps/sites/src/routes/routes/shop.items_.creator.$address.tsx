import Page from "@/features/shop/discovery/pages/Creator";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.items_.creator.$address";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("creator", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("creator");
export const headers = shopHeaders;

export default function ShopCreatorRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
