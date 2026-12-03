import Page from "@/features/shop/market/pages/MyFavorites";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.my-favorites";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("myFavorites", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("myFavorites");
export const headers = shopHeaders;

export default function ShopMyFavoritesRoute() {
  return (
    <ShopPage>
      <Page />
    </ShopPage>
  );
}
