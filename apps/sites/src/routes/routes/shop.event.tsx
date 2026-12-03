import Page from "@/features/shop/discovery/pages/Event";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.event";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("event", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("event");
export const headers = shopHeaders;

export default function ShopEventRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
