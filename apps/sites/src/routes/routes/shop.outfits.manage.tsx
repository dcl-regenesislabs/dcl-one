import Page from "@/features/shop/discovery/pages/OutfitStudio";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.outfits.manage";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("outfitStudioManage", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("outfitStudioManage");
export const headers = shopHeaders;

export default function ShopOutfitStudioManageRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
