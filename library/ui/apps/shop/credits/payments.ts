// from: shop@94584a5c:app/src/lib/payments.ts
// The "get credits" money path: the pack catalogue (authoritative on the server; the bundled packs are
// only a typed fallback so the no-funds pickers render before or without the fetch), which packs a
// no-funds picker may honestly offer, and starting and awaiting a pack purchase. Credits are fixed USD:
// one credit is $0.10, and the charge (`usd`) is what the card pays while `credits` is what the balance
// gains; they differ on purpose (the Stripe fee). Nothing here exposes Stripe, cards or USDC.

import { CREDIT_PACKS, getPack, type CreditPack } from "@shop/credits/packs";
import { assertReviewLive, type ReviewToken } from "@shop/model/review";
import { type ShopClient } from "@shop/api/shop";
import type { PackOrderStatus } from "@shop/api/types";
import { createPackCheckoutReal, pollCreditGrantReal } from "./payments-stripe";
import { shopClient } from "@shop-host";

export type CheckoutSession = {
  orderId: string;
  /** Stripe's hosted page to send the browser to; absent when the server settles without leaving (mock). */
  url?: string;
  mock: boolean;
};

/** `pending` follows confirmed payment, `poll_timeout` has no such confirmation, and `missing` means the node has no order for this signer. */
export type OrderStatus = { status: PackOrderStatus["status"] | "initiated" | "crediting" | "abandoned" | "pending" | "poll_timeout" | "missing"; creditsGranted?: number; newBalance?: number; error?: string };

export interface CreditGrantPollOptions {
  intervalMs?: number;
  timeoutMs?: number;
  missingGraceMs?: number;
  signal?: AbortSignal;
  now?: () => number;
  /** Called on the first confirmed payment, even if a later read fails before the poll returns. */
  onPaymentConfirmed?: () => void;
}

export const MOCK_ORDER_PREFIX = "mock_cs_";

type PaymentsWindow = Window & typeof globalThis & { __SHOP_PAYMENTS__?: string };

/**
 * Mock payments exist only for stories and tests (`window.__SHOP_PAYMENTS__ = "mock"`). Unlike upstream,
 * a missing Stripe key never falls back to a mock: the node decides, and its answer is the order.
 */
export function isMockPayments(): boolean {
  return typeof window !== "undefined" && (window as PaymentsWindow).__SHOP_PAYMENTS__ === "mock";
}

/** Where a pack order is placed from, as the node records it: the web Shop, or the Explorer's own Buy Credits. */
export type PackOrderSource = "website" | "client";

/** Start a pack purchase: a Stripe hosted Checkout (real) or a local order that grants after a moment (mock). */
/**
 * A pack's checkout, for the buyer's confirmation `review`: read right before the order is created, and again once it is,
 * so a review that ended while it was created (a dialog closed, a listing changed) leaves for no checkout
 * (`ReviewEndedError`); the order it created is simply never paid.
 */
export async function createPackCheckout(packId: string, review: ReviewToken, client: ShopClient = shopClient(), source: PackOrderSource = "website"): Promise<CheckoutSession> {
  if (!packId) throw new Error("Unknown pack");
  assertReviewLive(review);
  const session = isMockPayments() ? { orderId: `${MOCK_ORDER_PREFIX}${packId}_${Date.now()}`, mock: true } : await createPackCheckoutReal(packId, client, source, review);
  assertReviewLive(review);
  return session;
}

/**
 * Wait for the verified webhook to grant the pack's credits (real) or simulate the grant (mock). Only with mock payments
 * on: otherwise a `mock_cs_` id is an order like any other, asked of the server, so a link carrying one never shows
 * Credits that were not bought.
 */
export async function pollCreditGrant(
  orderId: string,
  opts: CreditGrantPollOptions & { packs?: CreditPack[] } = {},
  client: ShopClient = shopClient(),
): Promise<OrderStatus> {
  if (isMockPayments() && orderId.startsWith(MOCK_ORDER_PREFIX)) {
    await new Promise((resolve) => setTimeout(resolve, opts.intervalMs ?? 300));
    const packId = orderId.slice(MOCK_ORDER_PREFIX.length).replace(/_\d+$/, "");
    const pack = getPack(packId, opts.packs ?? CREDIT_PACKS);
    return pack ? { status: "credited", creditsGranted: pack.credits } : { status: "failed", error: "Unknown pack" };
  }
  return pollCreditGrantReal(orderId, opts, client);
}
