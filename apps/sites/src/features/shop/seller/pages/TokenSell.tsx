// from: marketplace@3bf3662f:webapp/src/components/SellPage (SellPage.tsx, SellPage.css, SellModal/SellModal.tsx),
//       webapp/src/components/ConfirmInputValueModal, webapp/src/modules/order/utils.ts (getDefaultExpirationDate),
//       webapp/src/modules/translation/locales/en.json (sell_page.*); shop@2d3bf62:app/src/lib/trades.ts;
//       catalyrst-v2 sites/src/features/stories/marketplace/sell-list (the v2 sell wizard's steps)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.
import { useQueryClient } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { Link, useNavigate } from "react-router";

import { ShopSellForm } from "@dcl/one-ui";
import { isPolygon, type ChainId } from "@shop/model/chain";
import { formatMana } from "@shop/model/money";
import { shopPath } from "@shop/route-pages";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { sitesShopClient as shopClient } from "@/data/lib/auth/shop-client";
import { fetchLegacyOrders } from "@shop/market/lib/api";
import { confirmIntent, intentProvider } from "@shop/market/lib/intentProvider";
import { markListingCancelled } from "../../market/lib/dead-listings";
import { cancelLegacyOrder } from "../../market/purchase/executeOrder";
import { parseManaInput } from "../../market/lib/mana";
import { cancelTrade, createManaListing, ensureApproval, fetchTrade } from "../../market/lib/trades";
import { EnsureQueryClient, NetworkNotice, useShopProvider, useWrite, WalletGate, WriteStatus } from "../../market/components/kit";
import { listingLabel } from "../../market/components/AssetTile";
import { TokenFrame, useIsOwner, WithRouteToken, type TokenRecord } from "../../market/components/TokenAction";
import { postListingWithRetry } from "../lib/import";
import { patchManageCaches } from "../lib/manage-cache";
import { MarketSignIn } from "./SellerSignIn";
import "./sellerpages.css";

const DAY = 86_400_000;
const DEFAULT_EXPIRATION_DAYS = 30;

export function dateInputValue(ms: number): string {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

function startOfInputDate(value: string): number {
  const [y, m, d] = value.split("-").map(Number);
  return y && m && d ? new Date(y, m - 1, d).getTime() : NaN;
}

type Step = "approve" | "cancel" | "sign" | "publish";
const STEP_TEXT: Record<Step, string> = {
  cancel: "Take the current listing down",
  approve: "Allow the marketplace to transfer items of this collection (once)",
  sign: "Sign the listing in your wallet",
  publish: "Publish it in the Shop",
};

export function SellForm({ token, now = Date.now }: { token: TokenRecord; now?: () => number }) {
  const qc = useQueryClient();
  const navigate = useNavigate();
  const { account } = useShopWallet();
  const provider = useShopProvider();
  const relist = token.isOnSale;
  const current = token.listing?.price?.kind === "mana" ? token.listing.price.wei : null;
  const [price, setPrice] = useState(() => (relist && current ? formatMana(current) : ""));
  const [expiresAt, setExpiresAt] = useState(() => dateInputValue(now() + DEFAULT_EXPIRATION_DAYS * DAY));
  const [step, setStep] = useState<Step | null>(null);
  const write = useWrite();
  const amount = useMemo(() => parseManaInput(price), [price]);
  const expiresAtMs = startOfInputDate(expiresAt);
  const invalidDate = !Number.isFinite(expiresAtMs) || expiresAtMs < now();
  const steps: Step[] = relist ? ["cancel", "approve", "sign", "publish"] : ["approve", "sign", "publish"];
  const back = () => navigate(shopPath("tokenDetail", { contractAddress: token.contractAddress, tokenId: token.tokenId }));

  if (write.state.kind === "done" && amount) {
    return (
      <div className="mk-section" data-testid="shop-sell-done">
        <p role="status">
          “{token.name}” is on sale for {formatMana(amount, { group: true })} MANA.
        </p>
        <Link className="mk-link" to={shopPath("tokenDetail", { contractAddress: token.contractAddress, tokenId: token.tokenId })}>
          View it in the Shop
        </Link>
      </div>
    );
  }

  const submit = () => {
    if (!amount || invalidDate) return;
    void write.run("Preparing your listing…", "Listed.", async (progress, review) => {
      const go = (s: Step) => {
        setStep(s);
        progress(`${STEP_TEXT[s]}…`);
      };
      if (relist) {
        go("cancel");
        if (token.listing?.tradeId) {
          const old = await fetchTrade(token.listing.tradeId);
          await cancelTrade({ provider: provider!, review, trade: old });
          markListingCancelled(qc, old.id);
        } else {
          const [order] = await fetchLegacyOrders(shopClient(), { contractAddress: token.contractAddress, tokenId: token.tokenId, owner: token.owner });
          if (order) await cancelLegacyOrder({ provider: provider!, review, order });
        }
      }
      go("approve");
      await ensureApproval({ provider: provider!, review, contractAddress: token.contractAddress, chainId: token.chainId as ChainId });
      go("sign");
      // The listing as confirmed here: this token, this price to this account, until this date.
      const confirmed = confirmIntent({
        kind: "listing",
        account: account ?? "",
        chainId: token.chainId as ChainId,
        asset: { kind: "token", contract: token.contractAddress, tokenId: BigInt(token.tokenId) },
        price: { kind: "mana", wei: amount },
        beneficiary: account ?? "",
        uses: 1,
        expiresAtMs,
      });
      const trade = await createManaListing({
        provider: intentProvider(provider!, confirmed, () => review.live()),
        review,
        nft: { contractAddress: token.contractAddress, tokenId: token.tokenId, chainId: token.chainId as ChainId },
        priceWei: amount,
        expiresAtMs,
      });
      go("publish");
      const created = await postListingWithRetry(trade, { review });
      patchManageCaches(qc, { address: account ?? undefined, contractAddress: token.contractAddress, tokenId: token.tokenId }, { kind: "listed", price: { kind: "mana", wei: amount }, tradeId: created.id });
      await qc.invalidateQueries({ queryKey: ["token", token.contractAddress, token.tokenId] });
      return created.id;
    });
  };
  return <ShopSellForm
    name={token.name} network={isPolygon(token.chainId) ? "polygon" : "ethereum"} price={price}
    amount={amount ? formatMana(amount) : null} formattedAmount={amount ? formatMana(amount, { group: true }) : ""}
    expiresAt={expiresAt} minDate={dateInputValue(now())} invalidDate={invalidDate}
    currentListing={relist ? listingLabel(token) : undefined} busy={write.busy}
    progress={write.busy || write.state.kind === "failed" ? {labels: steps.map((s) => STEP_TEXT[s]), active: step ? steps.indexOf(step) : -1} : undefined}
    networkNotice={!isPolygon(token.chainId) && <NetworkNotice chainId={token.chainId}/>} status={<WriteStatus state={write.state}/>}
    onPrice={setPrice} onExpiration={value => setExpiresAt(value || dateInputValue(now() + DEFAULT_EXPIRATION_DAYS * DAY))}
    matchesPrice={value => !!amount && parseManaInput(value) === amount} onCancel={back} onList={submit}
  />;
}

export function TokenSellView({ token }: { token: TokenRecord }) {
  const owner = useIsOwner(token);
  const relist = token.isOnSale;
  return (
    <TokenFrame
      token={token}
      title={relist ? "Update your listing" : "List for sale"}
      subtitle={
        <>
          Set a {relist ? "new " : ""}price and expiration date for <b>{token.name}</b>.
        </>
      }
    >
      {!owner ? (
        <p role="alert" data-testid="shop-not-owner">
          You are not the owner of <b>{token.name}</b>.
        </p>
      ) : (
        // Reached only through the Marketplace's gate (market/access.tsx), which needs the node's resales on.
        <WalletGate what="Listing an item">
          <SellForm token={token} />
        </WalletGate>
      )}
    </TokenFrame>
  );
}

export default function TokenSell() {
  const { account } = useShopWallet();
  if (!account) return <MarketSignIn />;
  return (
    <EnsureQueryClient>
      <div className="seller-token">
        <WithRouteToken title="List for sale">{(token) => <TokenSellView token={token} />}</WithRouteToken>
      </div>
    </EnsureQueryClient>
  );
}
