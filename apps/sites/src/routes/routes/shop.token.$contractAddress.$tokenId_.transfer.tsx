import Page from "@/features/shop/market/pages/TokenTransfer";
import { MarketplaceGate } from "@ui/shop/market/access";

import { shopLoader } from "../shop/loader.server";
import { ShopPage, shopClientLoader, shopHeaders, shopMeta } from "../shop/page";

import type { Route } from "./+types/shop.token.$contractAddress.$tokenId_.transfer";

export const loader = ({ request, params, context }: Route.LoaderArgs) => shopLoader("tokenTransfer", request, params, context);
export const clientLoader = shopClientLoader;
export const meta = shopMeta("tokenTransfer");
export const headers = shopHeaders;

export default function ShopTokenTransferRoute() {
  return (
    <ShopPage>
      <MarketplaceGate>
        <Page />
      </MarketplaceGate>
    </ShopPage>
  );
}
