import Page from "@/features/shop/names/NamesHub";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.names";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("names", request, params, context);
export const meta = shopMeta("names");
export const headers = shopHeaders;

export default function ShopNamesRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
