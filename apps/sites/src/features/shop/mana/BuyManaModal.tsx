// Buy MANA by card with Transak: the introduction, Transak's widget in a frame (it asks for the amount), then the order
// followed to its end. The node holds the partner key and makes the widget URL; the order is read signed, since only its
// wallet may read it, and only that read says how the order goes: the widget's messages are hints.
// from: decentraland-dapps@965326d:src/containers/BuyManaWithFiatModal (the flow) and src/modules/gateway/transak
// (the widget's events and the order statuses). decentraland-dapps: Apache-2.0, Copyright Decentraland Foundation.

import { useContext, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { QueryClientContext } from "@tanstack/react-query";

import { ShopBuyManaDialog, type ShopBuyManaOutcome, type ShopBuyManaStep } from "@dcl/one-ui";
import { isShopApiError } from "@shop/api/client";
import { explorerTxUrl } from "@shop/checkout/chain/explorer";
import { selectEthereumChain, selectSettlementChain } from "@shop/checkout/chain/selection";
import { fetchTransakOrder, fetchTransakWidgetUrl } from "@shop/checkout/lib/api";
import {
  TRANSAK_FOLLOW_MS,
  TRANSAK_MAX_BACKOFF_POLLS,
  isTransakAwaitingPayment,
  readTransakMessage,
  type TransakNetwork,
  type TransakOrderEvent,
} from "@shop/checkout/lib/transak";
import { shopChainEnvironment } from "@web-core/shop-chain-env";

import { sitesShopClient } from "@/data/lib/auth/shop-client";
import { invalidateAfterManaDelivered } from "@/data/lib/shop/transak";

import { followTransakOrder, manaLandedOn, mergeRead, type TransakFollowHint, type TransakOrderRead } from "./followTransakOrder";
import {
  claimManaFollow,
  clearPendingManaOrder,
  releaseManaFollow,
  useCountedBuyManaDialog,
  writePendingManaOrder,
  type PendingManaOrder,
} from "./pendingManaOrder";

/** How often an order on its way is read again. */
export const ORDER_POLL_MS = 5_000;

/**
 * An order this dialog opens on, rather than on the introduction: the page's notice hands over the order it follows.
 * Without `end`, the dialog follows the order until `startedAt` plus the follow window, as if it had never closed. With
 * `end`, it shows how the order ended, which the notice already read.
 */
export type BuyManaResume = PendingManaOrder & {
  end?: { outcome: Exclude<ShopBuyManaOutcome, "pending">; read: TransakOrderRead; reason: string | null };
};

/** The dialog's state. `widget` and `status` keep the network Transak was opened with. */
type Phase =
  | { kind: "intro"; busy: boolean; error: string | null }
  | { kind: "widget"; url: string | null; network: TransakNetwork; waiting?: string }
  | {
      kind: "status";
      outcome: ShopBuyManaOutcome;
      order: TransakOrderEvent | null;
      read: TransakOrderRead;
      reason: string | null;
      network: TransakNetwork;
      /** What the widget's message said when it named the order: a failure or a cancellation, or null (success, a close). */
      hint: TransakFollowHint;
    };

/** One order's events read together: a later event's known fields over the earlier ones, a field it omits kept. */
function mergeOrder(known: TransakOrderEvent | null, next: TransakOrderEvent): TransakOrderEvent {
  if (!known || known.id !== next.id) return next;
  const merged: TransakOrderEvent = { ...known };
  if (next.status !== undefined) merged.status = next.status;
  if (next.cryptoAmount !== undefined) merged.cryptoAmount = next.cryptoAmount;
  if (next.network !== undefined) merged.network = next.network;
  return merged;
}

/** The delivery on the network's explorer; `explorerTxUrl` builds it only for a well-formed 0x hash. */
function explorerFor(network: TransakNetwork, hash: string | null | undefined): string | null {
  if (!hash) return null;
  const environment = shopChainEnvironment();
  return explorerTxUrl(network === "ethereum" ? selectEthereumChain(environment) : selectSettlementChain(environment), hash);
}

/** The dialog's first state: the introduction, or the order it resumes. */
function initialPhase(resume: BuyManaResume | undefined): Phase {
  if (!resume) return { kind: "intro", busy: false, error: null };
  const order = { id: resume.orderId };
  return resume.end
    ? { kind: "status", outcome: resume.end.outcome, order, read: resume.end.read, reason: resume.end.reason, network: resume.network, hint: resume.hint }
    : { kind: "status", outcome: "pending", order, read: {}, reason: null, network: resume.network, hint: resume.hint };
}

/**
 * The Buy MANA dialog for `account`, which receives the MANA, opening Transak on `network` (the LAND notice's Ethereum,
 * a wallet card's own). It starts on the introduction; Continue opens Transak, which asks for the amount. Closing
 * Transak without a purchase closes the dialog. An order it follows is kept in this browser (`pendingManaOrder`), so
 * closing the dialog hands the order to the page's notice; whoever sees the order end forgets it.
 */
export default function BuyManaModal({
  account,
  network,
  onClose,
  onViewBalance,
  resume,
  returnFocusRef,
  returnFocusFallbackRef,
  returnFocusLanded,
  pollMs = ORDER_POLL_MS,
  followMs = TRANSAK_FOLLOW_MS,
}: {
  account: string;
  network: TransakNetwork;
  onClose: () => void;
  /** Where "You're all set!" sends the buyer to see the MANA; without it the dialog offers only Continue shopping. */
  onViewBalance?: () => void;
  /** An order to open on (the notice's View status, or the end it saw), instead of the introduction. */
  resume?: BuyManaResume;
  /** Where focus goes when the dialog closes, instead of the control that opened it. */
  returnFocusRef?: RefObject<HTMLElement | null>;
  /** Where focus goes when that control left the page while the dialog was open. */
  returnFocusFallbackRef?: RefObject<HTMLElement | null>;
  /**
   * Instead of `returnFocusFallbackRef`, one control per network: the fallback is the one for the network the MANA went
   * to, as the dialog last knew it when it closed (its own reads included), or the network it opened on.
   */
  returnFocusLanded?: Partial<Record<TransakNetwork, RefObject<HTMLElement | null>>>;
  /** How often an order on its way is read again (tests shorten it). */
  pollMs?: number;
  /** How long one order is followed before the dialog stops checking (tests shorten it). */
  followMs?: number;
}) {
  const queryClient = useContext(QueryClientContext);
  const [phase, setPhase] = useState<Phase>(() => initialPhase(resume));
  useCountedBuyManaDialog();
  // When the followed order's follow started: a resumed order keeps its own, so its window never restarts.
  const startedRef = useRef<{ orderId: string; at: number } | null>(resume ? { orderId: resume.orderId, at: resume.startedAt } : null);
  const frameRef = useRef<HTMLIFrameElement>(null);
  // The order the widget created, kept apart from the phase: its successful and failed events may not repeat the id.
  const orderRef = useRef<TransakOrderEvent | null>(null);
  const onCloseRef = useRef(onClose);
  useEffect(() => {
    onCloseRef.current = onClose;
  });
  // Whether this dialog is still on screen. Both entries unmount it when it closes, so a read that returns after that
  // belongs to a dialog that is gone, and must not close or change a dialog opened since. Set in the setup too, not only
  // by the initial value, so a development double mount (mount, unmount, mount) leaves it true.
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const open = async () => {
    orderRef.current = null;
    setPhase({ kind: "intro", busy: true, error: null });
    try {
      const url = await fetchTransakWidgetUrl(
        { walletAddress: account, defaultNetwork: network, productsAvailed: "BUY" },
        sitesShopClient(),
      );
      setPhase({ kind: "widget", url, network });
    } catch (error) {
      // The node answers 503 without the Transak settings. Anything else is worth one more try: no amount is sent, so
      // there is nothing Transak could keep refusing.
      const off = isShopApiError(error) && error.status === 503;
      setPhase({
        kind: "intro",
        busy: false,
        error: off ? "Card purchases aren't available right now." : "Transak couldn't open its checkout. Try again in a moment.",
      });
    }
  };

  // No purchase was made: the dialog closes, as the old marketplace's did when its widget closed.
  const noPurchase = () => {
    orderRef.current = null;
    onCloseRef.current();
  };

  // The widget's messages, only from its own frame and origin. A layout effect, so the listener is in place in the same
  // commit that puts the frame in the page: there is no moment when the frame exists and nothing hears it.
  const widgetUrl = phase.kind === "widget" ? phase.url : null;
  const widgetNetwork = phase.kind === "widget" ? phase.network : network;
  useLayoutEffect(() => {
    if (!widgetUrl) return;
    const origin = new URL(widgetUrl).origin;
    const opened = widgetNetwork;
    const follow = (order: TransakOrderEvent, hint: TransakFollowHint = null) =>
      setPhase({ kind: "status", outcome: "pending", order, read: {}, reason: null, network: opened, hint });
    // The widget closed on an order it named: only the node knows whether it was paid (the widget may close before it
    // reports a payment), so one signed read decides. Waiting for payment is no purchase. Anything else, a read that
    // failed included, is followed, so a paid order never offers a second purchase. While the read runs, the frame
    // leaves (its listener with it), so a second close can't start a second read.
    const settleClose = async (order: TransakOrderEvent) => {
      setPhase({ kind: "widget", url: null, network: opened, waiting: "Checking your order" });
      let awaiting = false;
      try {
        awaiting = isTransakAwaitingPayment((await fetchTransakOrder(order.id, sitesShopClient())).status);
      } catch {
        awaiting = false;
      }
      // Closed while the read ran: the answer is for a dialog that is gone (its onClose would close a newer one).
      if (!alive.current) return;
      if (awaiting) noPurchase();
      else follow(order);
    };
    const listen = (event: MessageEvent) => {
      if (event.origin !== origin || !frameRef.current || event.source !== frameRef.current.contentWindow) return;
      const read = readTransakMessage(event.data);
      if (!read) return;
      if (read.kind === "closed") {
        // Closed from inside the widget before any order: no purchase. With an order, the node decides.
        if (orderRef.current) void settleClose(orderRef.current);
        else noPurchase();
        return;
      }
      const order = read.order ? mergeOrder(orderRef.current, read.order) : orderRef.current;
      orderRef.current = order;
      if (read.kind === "order-created") return;
      // Success, failure and cancellation alike are hints: an order the widget named is followed, and the node's read
      // ends it. A failure or cancellation is kept, so a read that still awaits payment ends on it (see the follow).
      // An event about an order it never named can't be read: say so rather than spin.
      if (order) {
        follow(order, read.kind === "order-failed" ? "failed" : read.kind === "order-cancelled" ? "cancelled" : null);
        return;
      }
      const outcome: ShopBuyManaOutcome =
        read.kind === "order-successful" ? "untracked" : read.kind === "order-failed" ? "failed" : "cancelled";
      setPhase({ kind: "status", outcome, order: null, read: {}, reason: null, network: opened, hint: null });
    };
    window.addEventListener("message", listen);
    return () => window.removeEventListener("message", listen);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `noPurchase` reads stable refs
  }, [widgetUrl, widgetNetwork]);

  const phaseRef = useRef(phase);
  useEffect(() => {
    phaseRef.current = phase;
  });

  // The dialog goes away while Transak's widget knows an order: its X, its own close while that read runs, a wallet
  // switch, the page left. The buyer may have paid, so the order is kept for the page's notice, under the wallet this
  // dialog was for, marked `closed`: nobody saw the payment, so a read that says it still awaits one ends it as no
  // purchase (`followOutcome`), wherever that read is made. Nothing is read here: the buyer has left the dialog, and
  // the notice's first read settles it. A followed order is kept already; an ended one has nothing to keep.
  const accountRef = useRef(account);
  useEffect(() => {
    accountRef.current = account;
  });
  useEffect(
    () => () => {
      const order = orderRef.current;
      const now = phaseRef.current;
      if (!order || now.kind !== "widget") return;
      const owner = accountRef.current;
      writePendingManaOrder(owner, { orderId: order.id, network: now.network, startedAt: Date.now(), hint: "closed" });
    },
    [],
  );

  // Where focus falls back to, per network, resolved when the dialog closes. It must be one ref object for the dialog's
  // whole life: the Modal's open and close effect lists its fallback ref in its deps, so a new object would run that
  // effect again, hiding and reopening the dialog. A getter reads the network as the dialog last knew it instead.
  const landedRefs = useRef(returnFocusLanded);
  const landedNow = useRef<TransakNetwork>(network);
  useEffect(() => {
    landedRefs.current = returnFocusLanded;
    landedNow.current =
      phase.kind === "status" ? manaLandedOn(phase.read, phase.network, phase.order?.network) : phase.kind === "widget" ? phase.network : network;
  });
  const [landedFallback] = useState<RefObject<HTMLElement | null>>(() => ({
    get current() {
      return landedRefs.current?.[landedNow.current]?.current ?? null;
    },
  }));

  // An order on its way is read again until it ends, the node refuses to read it, or `followMs` passes. Then the
  // dialog says it stopped checking: the MANA may still arrive. Each read keeps what it says (the amount, the network,
  // the transaction). The follow keys on the order alone, so storing a read neither restarts it nor resets its cap.
  const following = phase.kind === "status" && phase.outcome === "pending" && phase.order ? phase.order.id : null;
  // When `orderId`'s follow started: the first time it is asked, unless the order came resumed with its own.
  const startedAt = (orderId: string) => {
    if (startedRef.current?.orderId !== orderId) startedRef.current = { orderId, at: Date.now() };
    return startedRef.current.at;
  };
  // The order is kept from the moment it is followed, not only on close, so a reload while this dialog follows still
  // finds it; with the widget's hint, so whoever reads it next ends it the same way.
  const followNetwork = phase.kind === "status" ? phase.network : network;
  const followHint = phase.kind === "status" ? phase.hint : null;
  useEffect(() => {
    if (!following) return;
    writePendingManaOrder(account, { orderId: following, network: followNetwork, startedAt: startedAt(following), hint: followHint });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `startedAt` reads a ref
  }, [account, following, followNetwork, followHint]);
  useEffect(() => {
    if (!following) return;
    const update = (change: (now: Extract<Phase, { kind: "status" }>) => Phase) =>
      setPhase((now) => (now.kind === "status" && now.order?.id === following ? change(now) : now));
    const stop = followTransakOrder({
      orderId: following,
      until: startedAt(following) + followMs,
      pollMs,
      // The buyer is watching this dialog: it always reads, and other tabs' notices hold off while it does. A read has
      // no bound here and the node's can run near a minute when Transak is slow (a timed-out call retried, a token
      // wait), so its claim holds for the longest backoff plus a poll, 13 polls (65 s). That bound is best effort, and
      // accepted: a read that outlasts it lets another tab's notice take the lapsed lease, and both may then act on the
      // same end. `keep` renews the lease over each wait; a tab closed on the dialog leaves it until then.
      mayRead: () => claimManaFollow(account, following, "dialog", pollMs * (TRANSAK_MAX_BACKOFF_POLLS + 1)),
      keep: (holdMs) => claimManaFollow(account, following, "dialog", holdMs),
      // The buyer watches this dialog, so it acts on the end it read: it takes the lease back first, so a notice that
      // took a lapsed lease meanwhile finds it gone after its own read and leaves the end to this dialog.
      holds: () => claimManaFollow(account, following, "dialog", pollMs * (TRANSAK_MAX_BACKOFF_POLLS + 1)),
      hint: () => (phaseRef.current.kind === "status" ? phaseRef.current.hint : null),
      onRead: (order, outcome) => {
        // A closed-on order (resumed from the notice) still awaiting payment: no purchase, as when the widget closes.
        if (outcome === "none") {
          clearPendingManaOrder(account, following);
          onCloseRef.current();
          return;
        }
        update((now) => ({
          ...now,
          read: mergeRead(now.read, order),
          ...(outcome === "pending" ? null : { outcome, reason: order.errorMessage ?? null }),
        }));
        if (outcome !== "pending") clearPendingManaOrder(account, following);
        if (outcome === "completed" && queryClient) {
          const now = phaseRef.current;
          const opened = now.kind === "status" ? now.network : network;
          const known = now.kind === "status" ? mergeRead(now.read, order) : mergeRead({}, order);
          invalidateAfterManaDelivered(queryClient, account, manaLandedOn(known, opened, now.kind === "status" ? now.order?.network : null));
        }
      },
      onStop: () => {
        clearPendingManaOrder(account, following);
        update((now) => ({ ...now, outcome: "untracked" }));
      },
    });
    return () => {
      stop();
      releaseManaFollow(account, following, "dialog");
    };
  }, [following, account, network, queryClient, pollMs, followMs]);

  // Another try after an order that ended without MANA: back to the introduction.
  const retry = () => {
    orderRef.current = null;
    setPhase({ kind: "intro", busy: false, error: null });
  };

  let step: ShopBuyManaStep;
  if (phase.kind === "intro") {
    step = { kind: "intro", onContinue: () => void open(), busy: phase.busy, error: phase.error };
  } else if (phase.kind === "widget") {
    step = { kind: "widget", url: phase.url, waiting: phase.waiting, frameRef };
  } else {
    const delivered = manaLandedOn(phase.read, phase.network, phase.order?.network);
    step = {
      kind: "status",
      outcome: phase.outcome,
      network: delivered,
      manaAmount: phase.read.cryptoAmount,
      txHref: explorerFor(delivered, phase.read.transactionHash),
      reason: phase.reason,
      onViewBalance,
      // No new purchase while this one may still deliver.
      onRetry: phase.outcome === "pending" || phase.outcome === "completed" || phase.outcome === "untracked" ? undefined : retry,
    };
  }
  return (
    <ShopBuyManaDialog
      step={step}
      onClose={onClose}
      returnFocusRef={returnFocusRef}
      returnFocusFallbackRef={returnFocusLanded ? landedFallback : returnFocusFallbackRef}
    />
  );
}
