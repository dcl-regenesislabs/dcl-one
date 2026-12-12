// The page's side of an order on its way (Figma B4, `mana-notice` state=processing): once the Buy MANA dialog closed
// on an order that may still deliver, the page's notice says the MANA is on its way, offers View status, and goes on
// following the order. When the order ends, the dialog opens on that end (B5 when the MANA arrived).

import { useContext, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { QueryClientContext } from "@tanstack/react-query";

import { TRANSAK_FOLLOW_MS } from "@shop/checkout/lib/transak";

import { invalidateAfterManaDelivered } from "@/data/lib/shop/transak";

import type { BuyManaResume } from "./BuyManaModal";
import { followTransakOrder, manaLandedOn, mergeRead, type FollowBackoff } from "./followTransakOrder";
import {
  claimManaFollow,
  clearPendingManaOrder,
  holdsManaFollow,
  isPendingManaOrderLive,
  parsePendingManaOrder,
  PENDING_POLL_MS,
  pendingManaOrderKey,
  releaseManaFollow,
  useBuyManaDialogOpen,
  usePendingManaOrder,
  type PendingManaOrder,
} from "./pendingManaOrder";

function subscribeVisibility(listener: () => void): () => void {
  document.addEventListener("visibilitychange", listener);
  return () => document.removeEventListener("visibilitychange", listener);
}

/** Whether the page is on screen: a hidden tab reads nothing. */
function useDocumentVisible(): boolean {
  return useSyncExternalStore(
    subscribeVisibility,
    () => document.visibilityState !== "hidden",
    () => true,
  );
}

/** How fast the Buy MANA surfaces of a page read an order (tests shorten them). */
export type BuyManaPace = { dialogPollMs?: number; noticePollMs?: number; followMs?: number };

export type BuyManaPending = {
  /** The order the notice shows as on its way, or null for the notice's default (or none, where it has no default). */
  pending: PendingManaOrder | null;
  /** The order the notice's dialog opens on: View status, or the end the notice saw. Null while it has none open. */
  dialog: BuyManaResume | null;
  /** View status: opens the dialog on the order on its way, which then follows it itself. */
  viewStatus: () => void;
  /** The notice's dialog closed. */
  closeDialog: () => void;
};

/**
 * `account`'s order on its way, as the notice shows it. Only one surface reads an order at a time, so one order never
 * has two end dialogs. On the page, while any Buy MANA dialog is open, the notice neither starts showing a new order nor
 * reads it. Across tabs and windows, the notice reads only while it holds the browser's lease on the order
 * (`claimManaFollow`), which a dialog always takes.
 * - A record whose window had already passed when the notice first saw it is dropped quietly.
 * - A hidden tab reads nothing. Coming back, it reads once even past the window (the order has most likely ended by
 *   then): an end shows that end, anything else says it stopped checking.
 * - Another tab ending the record returns the notice to its default with no dialog, and refreshes both networks'
 *   balances, since this tab can't tell how or where the order ended.
 */
export function useBuyManaPending(
  account: string | null,
  { pollMs = PENDING_POLL_MS, followMs = TRANSAK_FOLLOW_MS }: { pollMs?: number; followMs?: number } = {},
): BuyManaPending {
  const queryClient = useContext(QueryClientContext);
  const record = usePendingManaOrder(account);
  const dialogOpen = useBuyManaDialogOpen();
  const visible = useDocumentVisible();
  // The dialog belongs to the wallet it was opened for: another wallet drops it, so no wallet follows another's order.
  const [held, setHeld] = useState<{ account: string; dialog: BuyManaResume } | null>(null);
  if (held && held.account !== account) setHeld(null);
  const dialog = held && held.account === account ? held.dialog : null;

  // Whether each order was still in its window when this notice first saw it. A record written by a dialog on this
  // page always is; one found on load past its window is dropped without a word.
  const [sight, setSight] = useState<{ orderId: string; live: boolean } | null>(null);
  if (record && sight?.orderId !== record.orderId) {
    setSight({ orderId: record.orderId, live: isPendingManaOrderLive(record, Date.now(), followMs) });
  }
  const seen = record && sight?.orderId === record.orderId ? sight : null;
  const live = record && seen?.live ? record : null;
  useEffect(() => {
    if (account && record && seen && !seen.live) clearPendingManaOrder(account, record.orderId);
  }, [account, record, seen]);

  // The notice starts showing an order only while no Buy MANA dialog is open; once shown, it stays through View status.
  const [started, setStarted] = useState<string | null>(null);
  if (live && !dialogOpen && started !== live.orderId) setStarted(live.orderId);
  const pending = live && started === live.orderId ? live : null;

  // The order's backoff outlives each stop (a hidden tab, an open dialog), so coming back never reads before its retry
  // or a poll after the last read.
  const backoff = useRef<{ orderId: string; state: FollowBackoff } | null>(null);
  useEffect(() => {
    if (!account || !pending || dialogOpen || !visible) return;
    const order = pending;
    if (backoff.current?.orderId !== order.orderId) backoff.current = { orderId: order.orderId, state: { failures: 0, retryAt: 0, lastReadAt: 0 } };
    const stop = followTransakOrder({
      backoff: backoff.current.state,
      orderId: order.orderId,
      until: order.startedAt + followMs,
      pollMs,
      mayRead: () => claimManaFollow(account, order.orderId, "notice", pollMs * 2),
      keep: (holdMs) => claimManaFollow(account, order.orderId, "notice", holdMs),
      holds: () => holdsManaFollow(account, order.orderId, "notice"),
      hint: () => order.hint,
      onRead: (read, outcome) => {
        if (outcome === "pending") return;
        clearPendingManaOrder(account, order.orderId);
        // No purchase (a closed-on order never paid): the notice just returns to its default.
        if (outcome === "none") return;
        const known = mergeRead({}, read);
        if (outcome === "completed" && queryClient) invalidateAfterManaDelivered(queryClient, account, manaLandedOn(known, order.network));
        setHeld({ account, dialog: { ...order, end: { outcome, read: known, reason: read.errorMessage ?? null } } });
      },
      onStop: () => {
        clearPendingManaOrder(account, order.orderId);
        setHeld({ account, dialog: { ...order, end: { outcome: "untracked", read: {}, reason: null } } });
      },
    });
    return () => {
      stop();
      releaseManaFollow(account, order.orderId, "notice");
    };
  }, [account, pending, dialogOpen, visible, pollMs, followMs, queryClient]);

  // Another tab ended this wallet's order (or replaced it with a new one): its balances may have changed on either
  // network, and this tab can't tell which.
  useEffect(() => {
    if (!account || !queryClient) return;
    const key = pendingManaOrderKey(account);
    const ended = (event: StorageEvent) => {
      if (event.key !== key) return;
      const before = parsePendingManaOrder(event.oldValue);
      if (!before || !isPendingManaOrderLive(before, Date.now(), followMs)) return;
      const after = parsePendingManaOrder(event.newValue);
      if (after?.orderId === before.orderId) return;
      invalidateAfterManaDelivered(queryClient, account, "ethereum");
      invalidateAfterManaDelivered(queryClient, account, "polygon");
    };
    window.addEventListener("storage", ended);
    return () => window.removeEventListener("storage", ended);
  }, [account, queryClient, followMs]);

  return {
    pending,
    dialog,
    viewStatus: () => {
      if (account && pending) setHeld({ account, dialog: { ...pending } });
    },
    closeDialog: () => setHeld(null),
  };
}
