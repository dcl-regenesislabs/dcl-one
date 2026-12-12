// from: marketplace@3bf3662f:webapp/src/components/AssetPage/TransactionHistory/{TransactionHistory,utils}.tsx (an
// asset's latest sales, five a page, hidden while there is none). Copyright 2020 Metaverse Holdings Ltd.
// (marketplace), Apache-2.0. Read here and drawn by the library's ShopLatestSales (the design system's
// pdp-sales-table). An item's owners are the activity's Owners tab.

import { useState } from "react";

import { t } from "@shop/discovery/intl";
import { ShopLatestSales, useShopQuery } from "@dcl/one-ui";
import { useProfiles } from "@dcl/one-ui/apps/shop/useShopProfiles";
import { dateText, epochMs, relativeText } from "../../land/format";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchSales } from "@shop/market/lib/api";
import { ActivityLink, accountHref } from "./ItemActivity";

export const HISTORY_PAGE = 5;

const WEEK_MS = 7 * 24 * 60 * 60 * 1000;

/** The marketplace's "When": relative within a week ("1 day ago", as Figma's sales rows say), the date after. */
export function saleWhen(timestamp: number, now: number = Date.now()): string {
  const ms = epochMs(timestamp);
  return now - ms > WEEK_MS ? dateText(ms) : relativeText(ms, now, { counted: true });
}

/** The MANA a sale settled in: Ethereum's (mainnet, Sepolia) or Polygon's. */
function saleNetwork(chainId: number): "polygon" | "ethereum" {
  return chainId === 1 || chainId === 11_155_111 ? "ethereum" : "polygon";
}

function saleType(type: string): string {
  if (type === "order") return t("history.typeListing");
  if (type === "bid") return t("history.typeBid");
  if (type === "mint") return t("history.typeMint");
  return type;
}

/** Latest sales of one token (`tokenId`) or of every token of an item (`itemId`). */
export function LatestSales({ contractAddress, tokenId, itemId }: { contractAddress: string; tokenId?: string; itemId?: string }) {
  const [page, setPage] = useState(0);
  const target = tokenId ? { tokenId } : itemId ? { itemId } : null;
  const q = useShopQuery(
    target ? ["asset-sales", contractAddress.toLowerCase(), tokenId ?? "", itemId ?? "", page] : null,
    (signal) => fetchSales(shopClient(), { contractAddress: contractAddress.toLowerCase(), ...target, first: HISTORY_PAGE, skip: page * HISTORY_PAGE }, signal),
    { staleMs: 60_000, keepPrevious: true },
  );
  const rows = q.data?.items ?? [];
  const profiles = useProfiles(rows.flatMap((s) => [s.seller, s.buyer]));
  // Hidden only while the first page is empty: a later page that fails or comes back empty keeps its pager, so the
  // visitor can go back.
  if (rows.length === 0 && page === 0) return null;
  const total = q.data?.total ?? rows.length;
  return (
    <ShopLatestSales
      rows={rows.map((s) => ({
        key: s.id,
        seller: s.seller,
        buyer: s.buyer,
        type: saleType(s.type),
        when: saleWhen(s.createdAt),
        mana: s.manaWei,
        network: saleNetwork(s.chainId),
      }))}
      page={page}
      total={Math.max(total, page * HISTORY_PAGE + 1)}
      onPage={setPage}
      failed={q.error ? { onRetry: q.refetch } : null}
      Link={ActivityLink}
      accountHref={accountHref}
      profiles={profiles}
    />
  );
}
