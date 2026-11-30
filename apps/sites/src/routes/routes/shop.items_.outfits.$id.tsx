import Page from "@/features/shop/discovery/pages/OutfitDetail";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.items_.outfits.$id";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("outfitDetail", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("outfitDetail");
export const headers = shopHeaders;

export default function ShopOutfitRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
