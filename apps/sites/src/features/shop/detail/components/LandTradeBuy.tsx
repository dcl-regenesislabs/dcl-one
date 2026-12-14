// from: marketplace@3bf3662f:webapp/src/components/AssetPage/SaleActionBox/BuyNFTButtons/BuyNFTButtons.tsx,
//       webapp/src/modules/order/sagas.ts (EXECUTE_ORDER for an order with a tradeId: accept the signed trade)
// Copyright 2020 Metaverse Holdings Ltd. (marketplace), Apache-2.0.

import { useReviewAttempts } from "@dcl/one-ui/apps/shop/checkout/useReviewAttempts";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { useNavigate } from "react-router";

import { chainLabel, isPolygon, type ChainId } from "@shop/model/chain";
import { formatMana, type ManaWei } from "@shop/model/money";
import type { CartLineDisplay } from "@shop/model/purchase";
import { explorerTxUrl } from "@shop/checkout/chain/explorer";
import { myItemsRouteFor } from "@shop/discovery/lib/routes";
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
import { APPROVAL_STILL_PENDING, purchaseFailure, SALE_STILL_PENDING, type PurchaseFailure } from "../../market/lib/tx";
import { fetchTrade, TRADE_ASSET, type Trade } from "../../market/lib/trades";
import { buyTradeWithMana, type OrderPhase } from "../../market/purchase/executeOrder";
import { useShopWallet } from "@dcl/one-ui/apps/shop/wallet-account";
import { invalidateAfterPurchase } from "@shop/checkout/lib/after-purchase";

type LandTradeBuyProps = {
  name: string;
  /** How the page shows the LAND (its picture and category): the dialog's item. Its name alone without it. */
  display?: CartLineDisplay;
  tradeId: string;
   quoted: ManaWei;
  onClose(): void;
  onDone?(txHash: string): void;
  /** The sale was sent and is still confirming: the dialog stays on its notice, and the page may read the LAND again. */
  onPending?(txHash: string): void;
   loadTrade?: (tradeId: string) => Promise<Trade>;
  /** The LAND on sale, as its page's queries key it: a purchase reads that token again, not every token. */
  land?: { contractAddress: string; tokenId: string };
  /**
   * The page has moved from the order the buyer opened this on (another trade, price, network or token): Buy stays off
   * and the press's token (`@shop/model/review`) is revoked for good. Buying it takes closing and confirming again.
   */
  changed?: boolean;
};

type Phase = { kind: "review" } | { kind: "working"; step: OrderPhase } | { kind: "success"; txHash: string } | PurchaseFailure;

const STEP_TEXT: Record<OrderPhase, string> = {
  approving: "Allow the marketplace to use your MANA in your wallet…",
  confirming: "Confirm the purchase in your wallet…",
  pending: "Waiting for the transaction to confirm…",
};

export function tradeManaPrice(trade: Trade): ManaWei | null {
  const leg = trade.received.find((a) => a.assetType === TRADE_ASSET.ERC20);
  return leg && "amount" in leg ? (BigInt(leg.amount) as ManaWei) : null;
}

export default function LandTradeBuy({ name, display, tradeId, quoted, onClose, onDone, onPending, loadTrade = fetchTrade, land, changed = false }: LandTradeBuyProps) {
  const wallet = useShopWallet();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const [phase, setPhase] = useState<Phase>({ kind: "review" });
  const [accepted, setAccepted] = useState(false);
  // Each Buy press is a confirmation with a review token of its own (`@shop/model/review`): revoked for good on the first
  // change of the order on the page, and when the dialog goes.
  const attempts = useReviewAttempts(changed);
  const [trade, setTrade] = useState<{ value: Trade | null; failed: boolean }>({ value: null, failed: false });
  useEffect(() => {
    let live = true;
    loadTrade(tradeId).then(
      (value) => live && setTrade({ value, failed: false }),
      () => live && setTrade({ value: null, failed: true }),
    );
    return () => {
      live = false;
    };
  }, [tradeId, loadTrade]);

  // Only the trade this dialog shows: one loaded for an earlier order (the page replaced it meanwhile) is never bought.
  const current = trade.value && trade.value.id === tradeId ? trade.value : null;
  const price = current ? tradeManaPrice(current) : null;
  const chainId = (current?.chainId ?? 1) as ChainId;
  const network = chainLabel(chainId);
  const moved = price !== null && price !== quoted;
  const provider = wallet.session.kind === "web3" ? (wallet.host?.provider?.() ?? null) : null;
  const wrongNetwork = !!provider && wallet.chainId !== null && wallet.chainId !== chainId;
  const blocked = trade.failed
    ? "This listing could not be read. It may have been sold or cancelled."
    : !current
      ? "Reading the listing…"
      : price === null
        ? "This listing is not priced in MANA and cannot be bought here."
        : !provider
          ? "Connect a web3 wallet with MANA to buy this."
          : wallet.accountMismatch
            ? "Your wallet is on another account than the one you're signed in with. Switch it back, or sign in with it."
            : null;
  const ready = !changed && !blocked && !wrongNetwork && wallet.chainId === chainId && (!moved || accepted);
  const busy = phase.kind === "working";
  const shown = price ?? quoted;
  // The MANA that pays, on the trade's network: the head's balance.
  const mana = useManaBalance(provider ? wallet.account : null, chainId);
  const manaNetwork = isPolygon(chainId) ? "polygon" : "ethereum";
  const close = () => {
    if (!busy) onClose();
  };
  const dialog = useDialog(busy, close);

  async function buy() {
    if (!ready || !provider || busy || !current) return;
    setPhase({ kind: "working", step: "approving" });
    let sent: string | null = null;
    try {
      const hash = await buyTradeWithMana({
        provider,
        review: attempts.begin(),
        trade: current,
        onPhase: (step) => setPhase({ kind: "working", step }),
        onSubmitted: (h) => {
          sent = h;
        },
      });
      setPhase({ kind: "success", txHash: hash });
      // The trade spent MANA: the balances, the token and the buyer's lists are read again.
      invalidateAfterPurchase(qc, land);
      onDone?.(hash);
    } catch (e) {
      const failure = purchaseFailure(e, sent);
      setPhase(failure);
      if (failure.kind === "pending") {
        // The sale sent but not confirmed: the MANA is probably spent, so the balances are read again here too.
        invalidateAfterPurchase(qc, land);
        onPending?.(failure.txHash);
      }
    }
  }

  const item: CartLineDisplay = display ?? { name };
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
    <DialogShell dialog={dialog} label={`Buy ${name}`} testId="land-trade-buy" busy={busy} onClose={close} tall={busy} phase={phase.kind} status={status}>
      <DialogHead title={phase.kind === "success" ? "Purchase complete!" : "Buy Item"} balance={balance} busy={busy} onClose={close} testId="land-trade-buy" />

      {phase.kind === "review" ? (
        <DialogBody>
          {moved ? (
            <DialogWarning alert testId="order-price-moved">
              <label>
                <input type="checkbox" checked={accepted} onChange={(e) => setAccepted(e.target.checked)} />{" "}
                The price changed from <b>{formatMana(quoted, { group: true })} MANA</b> to <b>{formatMana(price!, { group: true })} MANA</b>. Buy at the new price.
              </label>
            </DialogWarning>
          ) : null}
          <DialogAsset display={item} priceCredits={0} priceMana={{ network: manaNetwork, wei: shown }} testId="order-asset" priceTestId="order-price" />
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
              <DialogButton variant="outline" onClick={() => navigate(myItemsRouteFor([item.category]))}>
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
