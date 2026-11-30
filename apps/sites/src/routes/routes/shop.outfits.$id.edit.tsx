import Page from "@/features/shop/discovery/pages/OutfitStudio";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.outfits.$id.edit";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("outfitStudioEdit", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("outfitStudioEdit");
export const headers = shopHeaders;

export default function ShopOutfitStudioEditRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
