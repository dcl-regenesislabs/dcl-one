import type { ShopClient } from "../api/shop";
import { fetchStoreMintState, resolveLiveCoupon, resolveLiveTrade } from "./lib/api";
import type { CartLine } from "../model/purchase";
import type { ListingCoupon, SignedTrade } from "./lib/trade";

export type TradeResolver = (line: CartLine) => Promise<SignedTrade | null>;
export type StoreResolver = (line: CartLine) => Promise<{ priceWei: string; available: number } | null>;
export type CouponResolver = (line: CartLine) => Promise<ListingCoupon | undefined>;

export type SettlementResolvers = { trade: TradeResolver; store: StoreResolver; coupon?: CouponResolver };

export type ReceiptWaitOptions = { timeoutMs?: number; pollMs?: number; now?: () => number; sleep?: (ms: number) => Promise<void> };

export function itemIdOf(line: CartLine): string | null {
  return line.asset.token.kind === "item" ? line.asset.token.itemId : null;
}

/** The live resolvers over the one client. */
export function liveResolvers(client: ShopClient): SettlementResolvers {
  return {
    trade: (line) => resolveLiveTrade({ tradeId: line.listing.tradeId, contractAddress: line.asset.contract, itemId: itemIdOf(line), chainId: line.asset.chainId }, client),
    store: async (line) => {
      const itemId = itemIdOf(line);
      return itemId ? fetchStoreMintState(line.asset.contract, itemId, line.asset.chainId, client) : null;
    },
    coupon: (line) => resolveLiveCoupon({ contractAddress: line.asset.contract, itemId: itemIdOf(line), chainId: line.asset.chainId, tradeId: line.listing.tradeId }, client),
  };
}
