// from: marketplace@3bf3662f:webapp/src/components/Routes/Routes.tsx (the buy/status routes) and the
//       BuyPage/StatusPage it renders (+ StatusPage.css, images/buy-nfts-status-page-stars-*.svg); v2 ui3/src/marketplace/pages/MkBuyStatusPage.tsx (moved here: its copy and
//       states). Marketplace UI: Apache-2.0, Copyright 2020 Metaverse Holdings Ltd.
import { useQuery } from "@tanstack/react-query";
import { Link, Navigate, useParams, useSearchParams } from "react-router";

import { ShopBuyStatus, type ShopBuyStatusState as BuyStatus } from "@dcl/one-ui";
import { CHAIN } from "@shop/model/chain";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { explorerTxUrl } from "@shop/checkout/chain/explorer";
import { settlementChainId } from "@ui/shop/checkout/chain/config";
import { SHOP_QUERY_KEYS } from "@ui/shop/checkout/lib/after-purchase";
import { fetchAssetDisplay } from "@ui/shop/checkout/lib/api";
import { showsWalletConfirmations } from "@ui/shop/checkout/lib/wallet-kind";
import { EnsureQueryClient, useShopServices } from "@ui/shop/checkout/services";
import { myItemsRouteFor } from "@shop/discovery/lib/routes";
import { fetchUserPurchases } from "@shop/credits/credits";
import { useSettlement } from "./useSettlement";

function useStatus(contractAddress: string, ids: { tokenId?: string; itemId?: string }): { status: BuyStatus; txUrl: string | null; loading: boolean } {
  const [params] = useSearchParams();
  const txHash = params.get("txHash");
  const chainId = Number(params.get("chainId")) || (ids.tokenId && contractAddress ? settlementChainId() : CHAIN.POLYGON);
  const settlement = useSettlement(txHash ? [{ hash: txHash, chainId }] : [], { skip: !txHash });
  const { client } = useShopServices();
  const wallet = useShopWallet();
  const account = wallet.account;
  const purchases = useQuery({
    queryKey: [SHOP_QUERY_KEYS.purchases, account, "status", contractAddress, ids.itemId, ids.tokenId],
    enabled: !txHash && !!account,
    queryFn: () => fetchUserPurchases(account!, { all: true, first: 50 }, client),
  });
  if (txHash) {
    const status: BuyStatus = settlement === "confirmed" ? "complete" : settlement === "failed" ? "failed" : "pending";
    return { status, txUrl: explorerTxUrl(chainId, txHash), loading: false };
  }
  const mine = (purchases.data?.items ?? [])
    .filter((p) => p.contractAddress?.toLowerCase() === contractAddress.toLowerCase() && (!ids.itemId || p.itemId === ids.itemId))
    .sort((a, b) => b.createdAt - a.createdAt)[0];
  if (!mine) return { status: "unknown", txUrl: null, loading: !!account && purchases.isPending };
  const url = mine.txHash ? explorerTxUrl(settlementChainId(), mine.txHash) : null;
  if (mine.status === "SETTLED") return { status: "complete", txUrl: url, loading: false };
  if (mine.status === "PENDING") return { status: "pending", txUrl: url, loading: false };
  return { status: mine.submittedTxHash ? "failed" : "cancelled", txUrl: url, loading: false };
}

async function fetchCategory(client: ReturnType<typeof useShopServices>["client"], contractAddress: string, ids: { tokenId?: string; itemId?: string }): Promise<string | null> {
  try {
    if (ids.itemId) {
      const body = await client.market.items<{ data?: { category?: string }[] }>({ contractAddress, itemId: ids.itemId, first: 1 });
      return body?.data?.[0]?.category ?? null;
    }
    if (ids.tokenId) {
      const body = await client.market.nfts<{ data?: { nft?: { category?: string } }[] }>({ contractAddress, tokenId: ids.tokenId, first: 1 });
      return body?.data?.[0]?.nft?.category ?? null;
    }
  } catch {
  }
  return null;
}

function BuyStatusScreen() {
  const { contractAddress = "", tokenId, itemId } = useParams();
  const { client } = useShopServices();
  const wallet = useShopWallet();
  const { status, txUrl, loading } = useStatus(contractAddress, { tokenId, itemId });
  const display = useQuery({
    queryKey: ["shop-asset-display", contractAddress, tokenId ?? null, itemId ?? null],
    queryFn: () => fetchAssetDisplay(contractAddress, { tokenId, itemId }, client),
    staleTime: 5 * 60_000,
  });
  const category = useQuery({
    queryKey: ["shop-asset-category", contractAddress, tokenId ?? null, itemId ?? null],
    queryFn: () => fetchCategory(client, contractAddress, { tokenId, itemId }),
    staleTime: 5 * 60_000,
  });
  if (status === "unknown" && !loading) return <Navigate to="/shop" replace />;
  const itemHref = tokenId ? `/shop/token/${contractAddress}/${tokenId}` : `/shop/item/${contractAddress}/${itemId}`;
  const section = category.data === "emote" ? "emote" : "wearable";
  const browseHref = `/shop/items?category=${section}`;
  const myItemsHref = myItemsRouteFor([section]);
  return (
    <ShopBuyStatus
      status={status}
      loading={loading}
      txUrl={showsWalletConfirmations(wallet.host?.walletKind ?? null) ? txUrl : null}
      thumbnail={display.data?.thumbnail}
      myItemsHref={myItemsHref}
      itemHref={itemHref}
      browseHref={browseHref}
      Link={Link}
    />
  );
}

export default function BuyStatusPage() {
  return (
    <EnsureQueryClient>
      <BuyStatusScreen />
    </EnsureQueryClient>
  );
}
