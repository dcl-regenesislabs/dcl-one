// from: marketplace@f3956826:webapp/src/components/AssetPage/SaleActionBox/BuyNFTButtons/BuyNFTButtons.tsx,
//       webapp/src/components/BuyPage/PriceHasChanged/PriceHasChanged.tsx, webapp/src/modules/order/sagas.ts
//       (EXECUTE_ORDER), webapp/src/modules/vendor/decentraland/OrderService.ts (execute)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.
// Buying a token listed on the legacy on-chain order contract (LAND parcels and estates, NAME resales,
// classic wearable resales) from its token page. MANA only: no credit price, no top-up, no credits+MANA.
// The cart cannot settle a single-asset order call, so this is the token page's own purchase: a web3
// wallet on the signed account and on the order's network, the MANA allowance for the legacy
// marketplace, then `executeOrder` at the order's exact price. A price that moved since the page's
// quote is shown and must be accepted; a broadcast that has not confirmed is pending, never re-sent.

import { useReviewAttempts } from "@dcl/one-ui/apps/shop/checkout/useReviewAttempts";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { useNavigate } from "react-router";
import type { Hex } from "viem";

import { invalidateAfterPurchase } from "@shop/checkout/lib/after-purchase";
import { explorerTxUrl } from "@shop/checkout/chain/explorer";
import { myItemsRouteFor } from "@shop/discovery/lib/routes";
import { chainLabel, isPolygon, type ChainId } from "@shop/model/chain";
import { formatMana, type ManaWei } from "@shop/model/money";
import type { CartLineDisplay } from "@shop/model/purchase";
import {
  CompleteBody,
  DialogAsset,
  DialogBody,
  DialogButton,
  DialogCtas,
  DialogHead,
  DialogLinkButton,
  DialogNote,
  DialogShell,
  DialogWarning,
  ErrorBody,
  PendingBody,
  ProcessingBody,
  useDialog,
  type DialogBalance,
} from "../../checkout/components/CheckoutDialog";
import { useManaBalance } from "../../credits/hooks";
import { APPROVAL_STILL_PENDING, purchaseFailure, SALE_STILL_PENDING, type PurchaseFailure, type WaitOptions } from "../../market/lib/tx";
import { executeLegacyOrder, type OrderPhase } from "../../market/purchase/executeOrder";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { landCategoryOf } from "@shop/land/contracts";
import { readEstateFingerprint } from "@shop/land/estate";
import { rpcReader, type ChainReader } from "@dcl/one-ui/apps/shop/land/evm";
import type { LegacyOrderRef } from "@shop/detail/api";

export type LegacyOrderBuyProps = {
  name: string;
  /** How the page shows the token (its picture, rarity, category and creator): the dialog's item. Its name alone without it. */
  display?: CartLineDisplay;
  contractAddress: string;
  tokenId: string;
  order: LegacyOrderRef;
  /** The server's MANA quote the page showed; the order's own price is what settles. */
  quoted: ManaWei | null;
  onClose(): void;
  onDone?(txHash: string): void;
  /** The sale was sent and is still confirming: the dialog stays on its notice, and the page may read the token again. */
  onPending?(txHash: string): void;
  wait?: WaitOptions;
  /** Reads the Estate registry (defaults to the node's read relay for the order's chain). */
  reader?: ChainReader;
  /** The page moved to another asset or listing since this dialog opened: it asks for review again instead of buying. */
  changed?: boolean;
};

type Phase = { kind: "review" } | { kind: "working"; step: OrderPhase } | { kind: "success"; txHash: string } | PurchaseFailure;

const STEP_TEXT: Record<OrderPhase, string> = {
  approving: "Allow the marketplace to use your MANA in your wallet…",
  confirming: "Confirm the purchase in your wallet…",
  pending: "Waiting for the transaction to confirm…",
};

export default function LegacyOrderBuy({ name, display, contractAddress, tokenId, order, quoted, onClose, onDone, onPending, wait, reader, changed = false }: LegacyOrderBuyProps) {
  const wallet = useShopWallet();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [phase, setPhase] = useState<Phase>({ kind: "review" });
  const [accepted, setAccepted] = useState(false);
  // Each Buy press is a confirmation with a review token of its own (`@shop/model/review`): revoked for good on the first
  // change of the listing, and when the dialog goes. The approval and the sale each read it right before the wallet is asked.
  const attempts = useReviewAttempts(changed);
  // An Estate is bought bound to the composition reviewed now: its registry fingerprint, read on open.
  const estate = landCategoryOf(contractAddress)?.category === "estate";
  const [fingerprint, setFingerprint] = useState<{ value: Hex | null; failed: boolean }>({ value: null, failed: false });
  useEffect(() => {
    if (!estate) return;
    const ctrl = new AbortController();
    let r: ChainReader;
    try {
      r = reader ?? rpcReader(order.chainId);
    } catch {
      setFingerprint({ value: null, failed: true });
      return;
    }
    readEstateFingerprint(r, contractAddress, tokenId, ctrl.signal).then(
      (value) => !ctrl.signal.aborted && setFingerprint({ value, failed: false }),
      () => !ctrl.signal.aborted && setFingerprint({ value: null, failed: true }),
    );
    return () => ctrl.abort();
  }, [estate, reader, order.chainId, contractAddress, tokenId]);
  const chainId = order.chainId as ChainId;
  const network = chainLabel(chainId);
  const price = BigInt(order.price) as ManaWei;
  const moved = quoted !== null && quoted !== price;
  const provider = wallet.session.kind === "web3" ? (wallet.host?.provider?.() ?? null) : null;
  const wrongNetwork = !!provider && wallet.chainId !== null && wallet.chainId !== chainId;
  const blocked = !provider
    ? "Connect a web3 wallet with MANA to buy this."
    : wallet.accountMismatch
      ? "Your wallet is on another account than the one you're signed in with. Switch it back, or sign in with it."
      : estate && fingerprint.failed
        ? "We couldn't read this Estate's parcels to confirm what you are buying. Try again in a moment."
        : estate && !fingerprint.value
          ? "Reading this Estate's parcels…"
          : null;
  const ready = !changed && !blocked && !wrongNetwork && wallet.chainId === chainId && (!moved || accepted);
  const busy = phase.kind === "working";
  // The MANA that pays, on the order's network: the head's balance.
  const mana = useManaBalance(provider ? wallet.account : null, chainId);
  const manaNetwork = isPolygon(chainId) ? "polygon" : "ethereum";
  const close = () => {
    if (!busy) onClose();
  };
  const dialog = useDialog(busy, close);

  async function buy() {
    if (!ready || !provider || busy) return;
    setPhase({ kind: "working", step: "approving" });
    let sent: string | null = null;
    try {
      const hash = await executeLegacyOrder({
        provider,
        review: attempts.begin(),
        order: { contractAddress, tokenId, price: order.price, chainId: order.chainId, marketplaceAddress: order.marketplaceAddress },
        ...(estate && fingerprint.value ? { fingerprint: fingerprint.value } : {}),
        onPhase: (step) => setPhase({ kind: "working", step }),
        onSubmitted: (h) => {
          sent = h;
        },
        wait,
      });
      setPhase({ kind: "success", txHash: hash });
      // The order spent MANA: the balances, the token and the buyer's lists are read again.
      invalidateAfterPurchase(qc, { contractAddress, tokenId });
      onDone?.(hash);
    } catch (e) {
      const failure = purchaseFailure(e, sent);
      setPhase(failure);
      if (failure.kind === "pending") {
        // The sale sent but not confirmed: the MANA is probably spent, so the balances are read again here too.
        invalidateAfterPurchase(qc, { contractAddress, tokenId });
        onPending?.(failure.txHash);
      }
    }
  }

  const shown: CartLineDisplay = display ?? { name };
  const amount = `${formatMana(price, { group: true })} MANA`;
  const balance: DialogBalance = { mana: mana.data == null ? null : (mana.data as ManaWei), network: manaNetwork };
  const confirming = phase.kind === "pending" || phase.kind === "approval-pending" ? phase : null;
  // What is read out as the purchase moves: each wallet step, an approval or a sale still confirming, the purchase done.
  // Failures and a moved price are announced as alerts where they are drawn.
  const status =
    phase.kind === "working"
      ? STEP_TEXT[phase.step]
      : phase.kind === "pending"
        ? SALE_STILL_PENDING
        : phase.kind === "approval-pending"
          ? APPROVAL_STILL_PENDING
          : phase.kind === "success"
            ? `Purchase complete. ${name} is on its way to your wallet.`
            : "";
  const txUrl = confirming ? explorerTxUrl(chainId, confirming.txHash) : null;
  const switching = wallet.pendingChainId !== null;
  if (typeof document === "undefined") return null;
  return createPortal(
    <DialogShell dialog={dialog} label={`Buy ${name}`} testId="legacy-order-buy" busy={busy} onClose={close} tall={busy} phase={phase.kind} status={status}>
      <DialogHead title={phase.kind === "success" ? "Purchase complete!" : "Buy Item"} balance={balance} busy={busy} onClose={close} testId="legacy-order-buy" />

      {phase.kind === "review" ? (
        <DialogBody>
          {moved ? (
            <DialogWarning alert testId="order-price-moved">
              <label>
                <input type="checkbox" checked={accepted} onChange={(e) => setAccepted(e.target.checked)} />{" "}
                The price changed from <b>{formatMana(quoted!, { group: true })} MANA</b> to <b>{amount}</b>. Buy at the new price.
              </label>
            </DialogWarning>
          ) : null}
          <DialogAsset display={shown} priceCredits={0} priceMana={{ network: manaNetwork, wei: price }} testId="order-asset" priceTestId="order-price" />
          <DialogNote>
            Paid with MANA from your wallet on <b>{network}</b>. Your wallet also pays the network fee.
          </DialogNote>
          {changed ? (
            <DialogWarning status testId="purchase-changed">
              This listing changed. Close and review it again.
            </DialogWarning>
          ) : null}
          {blocked ? <DialogWarning status>{blocked}</DialogWarning> : null}
          {!blocked && wrongNetwork ? (
            <DialogWarning status testId="order-network">
              Your wallet is on <b>{chainLabel(wallet.chainId!)}</b>. This purchase runs on <b>{network}</b>.
            </DialogWarning>
          ) : null}
          <DialogCtas>
            {!blocked && wrongNetwork ? (
              <DialogButton variant="gradient" full disabled={switching} onClick={() => void wallet.switchTo(chainId)} data-testid="order-switch">
                {switching ? "Confirm in your wallet…" : `Switch to ${network}`}
              </DialogButton>
            ) : (
              <DialogButton variant="gradient" full onClick={() => void buy()} disabled={!ready} data-testid="order-buy">
                Buy
              </DialogButton>
            )}
          </DialogCtas>
        </DialogBody>
      ) : null}

      {phase.kind === "working" ? <ProcessingBody text={STEP_TEXT[phase.step]} /> : null}

      {confirming ? (
        <PendingBody text={confirming.kind === "pending" ? SALE_STILL_PENDING : APPROVAL_STILL_PENDING} testId="order-pending">
          <DialogCtas>
            <DialogButton variant="outline" full={!txUrl} onClick={close}>
              Close
            </DialogButton>
            {txUrl ? (
              <DialogLinkButton variant="ruby" href={txUrl} target="_blank" rel="noreferrer">
                View transaction
              </DialogLinkButton>
            ) : null}
          </DialogCtas>
        </PendingBody>
      ) : null}

      {/* A listing that changed while the wallet asked can't be bought again from here: Close, and review it again. */}
      {phase.kind === "error" ? <ErrorBody message={phase.message} onClose={close} onRetry={changed ? undefined : () => setPhase({ kind: "review" })} /> : null}

      {phase.kind === "success" ? (
        <CompleteBody
          testId="order-complete"
          ctas={
            <DialogCtas stack>
              <DialogButton variant="outline" onClick={() => navigate(myItemsRouteFor([shown.category]))}>
                My items
              </DialogButton>
              <DialogButton variant="ruby" onClick={close}>
                Continue shopping
              </DialogButton>
            </DialogCtas>
          }
        >
          <b>Your purchase was successful!</b> {name} is on its way to your wallet.
        </CompleteBody>
      ) : null}
    </DialogShell>,
    document.body,
  );
}
