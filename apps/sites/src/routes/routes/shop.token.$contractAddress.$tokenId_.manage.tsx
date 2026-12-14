import Page from "@/features/shop/land/ManageAsset";
import { MarketplaceGate } from "@/features/shop/market/MarketplaceGate";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.token.$contractAddress.$tokenId_.manage";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("tokenManage", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("tokenManage");
export const headers = shopHeaders;

export default function ShopTokenManageRoute() {
  return (
    <ShopPage>
      <MarketplaceGate audience="web3">
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
