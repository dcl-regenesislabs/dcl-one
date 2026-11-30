import { shopFlags } from "@dcl/one-ui/apps/shop/flags";
import type { Opts } from "@shop/discovery/api";

import { sitesShopClient } from "../auth/shop-client";

export function shopReads(signal?: AbortSignal): Opts {
  return { client: sitesShopClient(), creatorSales: () => shopFlags().creatorSales, signal };
}
