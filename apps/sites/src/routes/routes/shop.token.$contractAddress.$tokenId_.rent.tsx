import Page from "@/features/shop/land/RentPage";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.token.$contractAddress.$tokenId_.rent";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("tokenRent", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("tokenRent");
export const headers = shopHeaders;

export default function ShopTokenRentRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="web3">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
