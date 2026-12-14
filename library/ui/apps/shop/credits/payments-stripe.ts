// from: shop@94584a5c:app/src/lib/payments-stripe.ts
// The real (Stripe-backed) pack path: POST /shop-api/v1/pack-orders answers the hosted Checkout URL the
// browser goes to (Stripe returns to `/shop/credits?order=<id>`, or `&canceled=1`), and GET
// /shop-api/v1/pack-orders/{orderId} is polled until the verified webhook grants the credits. The
// buyer's IANA zone rides on the order request (coarse, identifies nobody). A 404 right after the return
// can be read-replica lag, so the poll keeps waiting. At the deadline it distinguishes confirmed payment
// awaiting Credits from a timeout with no payment confirmation.

import { cardLimitMessage, newAccountCardLimit } from "@shop/model/card-limits";
import { isShopApiError } from "@shop/api/client";
import type { ShopClient } from "@shop/api/shop";
import type { ReviewToken } from "@shop/model/review";
import type { CheckoutSession, CreditGrantPollOptions, OrderStatus, PackOrderSource } from "./payments";

function buyerTimezone(): string | undefined {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined;
  } catch {
    return undefined;
  }
}

/** `review`, when given, is read after the order request is signed and right before it is sent (the Shop client). */
export async function createPackCheckoutReal(packId: string, client: ShopClient, source: PackOrderSource = "website", review?: ReviewToken): Promise<CheckoutSession> {
  const timezone = buyerTimezone();
  let checkout: Awaited<ReturnType<typeof client.packs.order>>;
  try {
    checkout = await client.packs.order({ packId, ...(timezone ? { timezone } : {}), source }, review ? { review } : undefined);
  } catch (error) {
    const limit = isShopApiError(error) ? newAccountCardLimit(error.body) : null;
    if (limit && error instanceof Error) error.message = cardLimitMessage(limit);
    throw error;
  }
  const { orderId, url } = checkout;
  if (!orderId) throw new Error("Checkout did not return an order");
  return { orderId, ...(url ? { url } : {}), mock: false };
}

/** Statuses the poll keeps waiting on, including an order whose payment state is still unknown. */
function stillWaiting(status: OrderStatus["status"]): boolean {
  return status === "processing" || status === "crediting" || status === "initiated" || status === "missing";
}

const delay = (ms: number, signal?: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    const t = setTimeout(resolve, ms);
    signal?.addEventListener(
      "abort",
      () => {
        clearTimeout(t);
        reject(new DOMException("Aborted", "AbortError"));
      },
      { once: true },
    );
  });

/**
 * The node's error for an order it has no record of for this signer: `ORDER_NOT_FOUND` in
 * services/catalyst/shop/src/credits/handlers/orders.rs, whose test `order_not_found_wire_body` pins its body. This
 * side's string is pinned in credits.test.ts.
 */
export const ORDER_NOT_FOUND = "order not found";

/** That error, as the client reads any of the node's errors (its code, as `creditsDisabled` does). */
function isOrderNotFound(e: unknown): boolean {
  return isShopApiError(e) && e.status === 404 && e.code === ORDER_NOT_FOUND;
}

/** A poll's answer. `heard`: the node itself gave this status, so the order exists for this signer. */
type Polled = { status: OrderStatus; heard: boolean };

async function fetchOrderStatus(orderId: string, client: ShopClient, signal?: AbortSignal): Promise<Polled> {
  try {
    const answer = (await client.packs.orderStatus(orderId, { signal })) as OrderStatus | null;
    return answer && typeof answer.status === "string" ? { status: answer, heard: true } : { status: { status: "processing" }, heard: false };
  } catch (e) {
    // The node's own "order not found": no order by that id for this signer. Any other 404 (a gateway's route during a
    // deploy) says nothing about the order, so the poll keeps waiting on it as before, and it is not the node's word.
    if (isOrderNotFound(e)) return { status: { status: "missing" }, heard: false };
    if (isShopApiError(e) && e.status === 404) return { status: { status: "processing" }, heard: false };
    throw e;
  }
}

export async function pollCreditGrantReal(
  orderId: string,
  opts: CreditGrantPollOptions = {},
  client: ShopClient,
): Promise<OrderStatus> {
  const { intervalMs = 1500, timeoutMs = 60_000, missingGraceMs = 15_000, signal } = opts;
  const now = opts.now ?? Date.now;
  const started = now();
  const deadline = started + timeoutMs;
  // `missing` takes the node's own "not found" and no status of the order from it: a gateway's 404 or an empty answer
  // in between is neither, so it can neither prove the order exists nor that it does not.
  let notFound = false;
  let heard = false;
  let paymentConfirmed = false;
  for (;;) {
    if (signal?.aborted) throw new DOMException("Aborted", "AbortError");
    const polled = await fetchOrderStatus(orderId, client, signal);
    const status = polled.status;
    if (status.status === "missing") notFound = true;
    else if (polled.heard) {
      heard = true;
      // The node also reports "processing" for unpaid orders. Only explicit "crediting" confirms payment.
      if (status.status === "crediting" && !paymentConfirmed) {
        paymentConfirmed = true;
        opts.onPaymentConfirmed?.();
      }
    }
    const missing = notFound && !heard;
    if (!stillWaiting(status.status)) return status;
    // The node writes the order before its checkout opens, so a return normally finds it at once; the grace is a margin,
    // not a wait. Never found past it: no such order for this signer, and nothing is on its way.
    if (missing && now() - started > missingGraceMs) return { status: "missing" };
    if (now() > deadline) {
      if (missing) return { status: "missing" };
      if (paymentConfirmed) return { status: "pending" };
      if (status.status === "initiated") return status;
      return { status: "poll_timeout" };
    }
    await delay(intervalMs, signal);
  }
}
