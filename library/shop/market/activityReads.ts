// from: shop@94584a5c:app/src/lib/api.ts (fetchUserSales, fetchOwnsItem);
// marketplace@f3956826:webapp/src/modules/activity/actions.ts (FETCH_USER_ACTIVITY_REQUEST).
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import type { ShopClient } from "../api/shop";
import type { SaleRecord } from "./activity";

type RawSale = {
  id: string;
  buyer: string;
  seller: string;
  contractAddress: string;
  tokenId: string | null;
  itemId: string | null;
  price: string;
  timestamp: number;
  txHash: string;
  category?: string;
  type?: string;
  chainId?: number;
};

function toSaleRecord(s: RawSale): SaleRecord {
  return {
    id: s.id,
    buyer: s.buyer,
    seller: s.seller,
    contractAddress: s.contractAddress,
    tokenId: s.tokenId ?? null,
    itemId: s.itemId ?? null,
    manaWei: s.price,
    createdAt: s.timestamp,
    txHash: s.txHash,
    category: s.category ?? s.type ?? "",
    chainId: typeof s.chainId === "number" ? s.chainId : null,
  };
}

/** The account's completed sales, by side (seller: what it sold; buyer: what it bought with MANA). MANA wei. */
export async function fetchUserSales(
  address: string,
  { role = "seller", first = 24, skip = 0 }: { role?: "seller" | "buyer"; first?: number; skip?: number } = {},
  client: ShopClient,
): Promise<{ items: SaleRecord[]; total: number }> {
  const body = await client.market.sales<{ data?: RawSale[]; total?: number }>({
    [role]: address.toLowerCase(),
    first,
    skip,
    sortBy: "recently_sold",
  });
  const items = (body?.data ?? []).map(toSaleRecord);
  return { items, total: body?.total ?? items.length };
}

/** Does `owner` hold a token of this item? (the success page's ownership check). */
export async function fetchOwnsItem(owner: string, contractAddress: string, itemId: string, client: ShopClient, signal?: AbortSignal): Promise<boolean> {
  const body = await client.market.nfts<{ total?: number; data?: unknown[] }>({ owner: owner.toLowerCase(), contractAddress, itemId, first: 1 }, { signal }).catch(() => null);
  return (body?.total ?? body?.data?.length ?? 0) > 0;
}

/** One entry of the signed wallet activity feed (`GET /shop-api/v1/activity`, marketplace FETCH_USER_ACTIVITY_REQUEST). */
export type WalletActivity = {
  id?: string;
  type?: string;
  txHash?: string;
  chainId?: number;
  status?: string;
  timestamp?: number;
  [key: string]: unknown;
};

/** The connected wallet's activity. Signed with the marketplace signer metadata. */
export async function fetchUserActivity(query: Record<string, string | number | undefined>, client: ShopClient): Promise<{ items: WalletActivity[]; total: number }> {
  const body = await client.market.activity<{ data?: WalletActivity[]; total?: number } | WalletActivity[]>(query);
  const items = Array.isArray(body) ? body : (body?.data ?? []);
  return { items, total: Array.isArray(body) ? items.length : (body?.total ?? items.length) };
}
