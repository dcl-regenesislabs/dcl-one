// Following one Transak order to its end with the node's signed read: the Buy MANA dialog follows the order it opened,
// and the pending notice follows it after the dialog closed. Both read the same way, end on the same outcomes and stop
// at the same time, so the loop and its rules live here once.

import type { ShopBuyManaOutcome } from "@dcl/one-ui";
import { isShopApiError } from "@shop/api/client";
import { fetchTransakOrder, type TransakOrderStatus } from "@shop/checkout/lib/api";
import { isTransakAwaitingPayment, transakOrderReadRetry, transakOutcome, type TransakNetwork } from "@shop/checkout/lib/transak";

import { sitesShopClient } from "@/data/lib/auth/shop-client";

/**
 * What is known of the order besides the node's reads: the widget said it failed or was cancelled; or `closed`, the
 * dialog went away from it before following it, so nobody saw the buyer pay; or null (the widget said it succeeded, or
 * closed with it, and the node's read then said it wasn't awaiting payment).
 */
export type TransakFollowHint = "failed" | "cancelled" | "closed" | null;

/** How one read leaves the order: an outcome the dialog shows, or `none`, no purchase: there is nothing to show. */
export type FollowOutcome = ShopBuyManaOutcome | "none";

/** What the node's signed order reads have said so far: a dialog shows only this. */
export type TransakOrderRead = Pick<TransakOrderStatus, "cryptoAmount" | "network" | "transactionHash">;

/**
 * Where the MANA lands: the node's order read once it says it, else what the widget said (the buyer may switch networks
 * inside Transak), else the network Transak was opened on. It picks the dialog's mark and explorer, the balances
 * refreshed and where focus goes after an end, so every surface reads it here.
 */
export function manaLandedOn(read: TransakOrderRead, opened: TransakNetwork, widgetSaid?: string | null): TransakNetwork {
  if (read.network) return read.network;
  return widgetSaid === "ethereum" || widgetSaid === "polygon" ? widgetSaid : opened;
}

/** A later read's known fields over the earlier ones; a field it omits is kept. */
export function mergeRead(known: TransakOrderRead, next: TransakOrderStatus): TransakOrderRead {
  return {
    cryptoAmount: next.cryptoAmount ?? known.cryptoAmount,
    network: next.network ?? known.network,
    transactionHash: next.transactionHash ?? known.transactionHash,
  };
}

/**
 * The outcome one node read means. While the node's order still awaits a payment, nothing was paid: an order the widget
 * said failed or was cancelled ends as it said, with another try; one the dialog went away from (`closed`) ends as no
 * purchase, as when the widget closes on an order awaiting payment. Any other status is read as usual: a failure
 * message with a PROCESSING read may still deliver.
 */
export function followOutcome(status: string | null | undefined, hint: TransakFollowHint): FollowOutcome {
  const outcome = transakOutcome(status);
  if (outcome !== "pending" || !hint || !isTransakAwaitingPayment(status)) return outcome;
  return hint === "closed" ? "none" : hint;
}

/**
 * One order's failed reads in a row, when the backoff lets the next read go out, and when the last read came back. A
 * caller that stops and starts the same order's follow (the notice: a hidden tab, View status, another tab rewriting the
 * record) keeps it, so a restart neither forgets the failures nor reads before their retry or a poll after the last
 * read. Switching tabs back and forth then costs no extra reads.
 */
export type FollowBackoff = { failures: number; retryAt: number; lastReadAt: number };

export type FollowTransakOrderOptions = {
  orderId: string;
  /**
   * When the follow gives up (epoch ms). Each follow's first read is made even past it; no read is scheduled past it. A
   * follow that left its last read before the end to the window holding the lease ends as it takes the lease back, with
   * no further read.
   */
  until: number;
  /** The wait between two reads that answered. */
  pollMs: number;
  /** The widget's hint for this order, read at each answer. */
  hint: () => TransakFollowHint;
  /** Each read that answered, with what it means. The follow ends after a read whose outcome isn't `pending`. */
  onRead: (order: TransakOrderStatus, outcome: FollowOutcome) => void;
  /** The follow stopped without an end: the node refused the read for good, or `until` came. */
  onStop: (why: "refused" | "window") => void;
  /** The signed order read (tests replace it). */
  read?: (orderId: string) => Promise<TransakOrderStatus>;
  /** Carried across restarts of this order's follow; a fresh one when omitted. */
  backoff?: FollowBackoff;
  /**
   * Whether this follower may read now (`claimManaFollow`: one follower per browser). While it may not, nothing is read
   * and it looks again each poll, past `until` too: the follower that reads ends the order and removes its record, which
   * stops this follow, or its lease lapses (its tab is gone) and this one reads in its place.
   */
  mayRead?: () => boolean;
  /**
   * Renews this follower's lease for `holdMs` as it schedules its next read, so a slow read or a long backoff never
   * outlasts it while the follower still follows.
   */
  keep?: (holdMs: number) => void;
  /**
   * Whether this follower may act on an end it read: whether it still holds the lease. If not, its lease lapsed while it
   * read and the follower that took it acts on the end; this one goes back to asking `mayRead` each poll.
   */
  holds?: () => boolean;
};

/**
 * Reads the order now, then again every `pollMs` until it ends, the node refuses to read it, or `until` passes. A read
 * that fails is tried again after a backoff (`transakOrderReadRetry`); a restart with a `backoff` it carries reads first
 * at that backoff's retry or a poll after its last read, whichever is later, not now. Returns the function that stops
 * it; after a stop no callback runs.
 */
export function followTransakOrder({
  orderId,
  until,
  pollMs,
  hint,
  onRead,
  onStop,
  read = (id) => fetchTransakOrder(id, sitesShopClient()),
  backoff = { failures: 0, retryAt: 0, lastReadAt: 0 },
  mayRead = () => true,
  keep = () => {},
  holds = () => true,
}: FollowTransakOrderOptions): () => void {
  let stopped = false;
  // This follow's read that answered pending (or failed) with no read left before `until`, left to the window that took
  // the lease. Kept per follow, not in the carried backoff: a restart (a hidden tab shown again) still makes its read past
  // the window, and an end this follow read and left is read again, and shown, when the lease comes back.
  let leftPastWindow = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const yieldFor = (ms: number) => {
    timer = setTimeout(() => void next(), ms);
  };
  const next = async () => {
    if (!mayRead()) return yieldFor(pollMs);
    // Taking the lease back after leaving the window's last read ends the follow with no further read. Two followers
    // whose reads outlast their leases would otherwise hand the lease back and forth past the window, each turn one
    // more read and no end.
    if (leftPastWindow) {
      onStop("window");
      return;
    }
    let delay = pollMs;
    try {
      const order = await read(orderId);
      if (stopped) return;
      backoff.lastReadAt = Date.now();
      backoff.failures = 0;
      backoff.retryAt = 0;
      const outcome = followOutcome(order.status, hint());
      if (outcome !== "pending" && !holds()) return yieldFor(pollMs);
      onRead(order, outcome);
      if (outcome !== "pending") return;
    } catch (error) {
      if (stopped) return;
      backoff.lastReadAt = Date.now();
      backoff.failures += 1;
      const retry = transakOrderReadRetry(isShopApiError(error) ? error.status : null, backoff.failures, pollMs);
      if (retry.kind === "stop") {
        if (!holds()) return yieldFor(pollMs);
        onStop("refused");
        return;
      }
      delay = retry.delayMs;
      backoff.retryAt = Date.now() + delay;
    }
    if (stopped) return;
    if (Date.now() + delay > until) {
      // As at the other ends: a follower whose lease another window took over (a read slower than the lease) leaves the
      // end to that window, so only one of them announces it.
      if (!holds()) {
        leftPastWindow = true;
        return yieldFor(pollMs);
      }
      onStop("window");
      return;
    }
    keep(delay + pollMs);
    timer = setTimeout(() => void next(), delay);
  };
  const wait = Math.max(backoff.retryAt, backoff.lastReadAt + pollMs) - Date.now();
  if (wait > 0) timer = setTimeout(() => void next(), wait);
  else void next();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}
