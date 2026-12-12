// The Transak card on-ramp as the web Shop drives it: the networks MANA is bought on, what an order's status means for
// the buyer, and the messages the embedded widget posts to its page.
// from: decentraland-dapps@965326d:src/modules/gateway/transak/{Transak.ts,types.ts} (the status mapping, the widget's
// events); @transak/transak-sdk@4.0.0 (the iframe's `{ event_id, data }` messages). decentraland-dapps: Apache-2.0,
// Copyright Decentraland Foundation.

import { formatMana, parseManaInput } from "../../model/money";

/** Where the bought MANA lands: Transak's network names, which are also the wallet's. */
export type TransakNetwork = "ethereum" | "polygon";

/** An order as the buyer sees it: still on its way, delivered, or ended without MANA. */
export type TransakOutcome = "pending" | "completed" | "failed" | "cancelled" | "refunded";

/**
 * A Transak order status read as an outcome, as decentraland-dapps' gateway did: awaiting payment, paid, processing and
 * the pending deliveries are on their way; EXPIRED reads as failed; an unknown status is still on its way.
 */
export function transakOutcome(status: string | null | undefined): TransakOutcome {
  switch (status) {
    case "COMPLETED":
      return "completed";
    case "REFUNDED":
      return "refunded";
    case "CANCELLED":
      return "cancelled";
    case "FAILED":
    case "EXPIRED":
      return "failed";
    default:
      return "pending";
  }
}

/**
 * Whether an order the widget created is still waiting for the buyer to pay: closing the widget then means no
 * purchase. An order with no status yet counts as waiting, since only a payment moves it on.
 */
export function isTransakAwaitingPayment(status: string | null | undefined): boolean {
  return status === undefined || status === null || status === "AWAITING_PAYMENT_FROM_USER";
}

/** The order ids the node's order read accepts (`is_order_id` in services/catalyst/shop/src/market/transak.rs). */
const ORDER_ID = /^[A-Za-z0-9-]{1,64}$/;

export function isTransakOrderId(id: unknown): id is string {
  return typeof id === "string" && ORDER_ID.test(id);
}

/** What the widget says about an order in its messages: its id, and what it was bought for when it says so. */
export type TransakOrderEvent = { id: string; status?: string; cryptoAmount?: number; network?: string };

export type TransakWidgetEvent =
  | { kind: "order-created" | "order-successful" | "order-failed" | "order-cancelled"; order: TransakOrderEvent | null }
  | { kind: "closed" };

const ORDER_EVENTS: Record<string, Exclude<TransakWidgetEvent["kind"], "closed">> = {
  TRANSAK_ORDER_CREATED: "order-created",
  TRANSAK_ORDER_SUCCESSFUL: "order-successful",
  TRANSAK_ORDER_FAILED: "order-failed",
  TRANSAK_ORDER_CANCELLED: "order-cancelled",
};

/** The order in an event's `data`: the order itself, or wrapped in `status` as some widget versions send it. */
function orderOf(data: unknown): TransakOrderEvent | null {
  const raw = data && typeof data === "object" ? (data as Record<string, unknown>) : null;
  const order = raw && raw.status && typeof raw.status === "object" ? (raw.status as Record<string, unknown>) : raw;
  if (!order || !isTransakOrderId(order.id)) return null;
  return {
    id: order.id,
    status: typeof order.status === "string" ? order.status : undefined,
    cryptoAmount: typeof order.cryptoAmount === "number" && Number.isFinite(order.cryptoAmount) ? order.cryptoAmount : undefined,
    network: typeof order.network === "string" ? order.network : undefined,
  };
}

/**
 * A widget message read as an event, or null for anything else (the SDK's `{ event_id, data }`). The caller checks that
 * the message came from the widget's own frame and origin before reading it.
 */
export function readTransakMessage(message: unknown): TransakWidgetEvent | null {
  if (!message || typeof message !== "object") return null;
  const { event_id: id, data } = message as { event_id?: unknown; data?: unknown };
  if (id === "TRANSAK_WIDGET_CLOSE") return { kind: "closed" };
  const kind = typeof id === "string" ? ORDER_EVENTS[id] : undefined;
  return kind ? { kind, order: orderOf(data) } : null;
}

/**
 * How long one order is followed, by its dialog and then by the page's notice, before the follow stops and says the
 * MANA still arrives.
 */
export const TRANSAK_FOLLOW_MS = 30 * 60_000;

/** The longest wait between two order reads after failures: 12 polls. */
export const TRANSAK_MAX_BACKOFF_POLLS = 12;

/**
 * The order read's refusals that asking again can't fix: an id the node rejects (400), a signer that is not the order's
 * wallet or whose identity expired (401, 403), an order Transak doesn't know (404).
 */
const FINAL_READ_STATUSES = new Set([400, 401, 403, 404]);

/** What to do after an order read failed: stop following, or read again after `delayMs`. */
export type TransakOrderReadRetry = { kind: "stop" } | { kind: "retry"; delayMs: number };

/**
 * After the `failures`-th failed order read in a row (1 for the first), with the node's HTTP `status` or null for a
 * network error: stop on a refusal that can't change, else read again after an exponential backoff from `pollMs` (×2,
 * ×4, ×8...) capped at 12 polls.
 */
export function transakOrderReadRetry(status: number | null, failures: number, pollMs: number): TransakOrderReadRetry {
  if (status !== null && FINAL_READ_STATUSES.has(status)) return { kind: "stop" };
  const polls = Math.min(2 ** Math.max(1, failures), TRANSAK_MAX_BACKOFF_POLLS);
  return { kind: "retry", delayMs: pollMs * polls };
}

/**
 * A positive finite number's shortest decimal text (what `String` prints), with any exponent expanded from its digits
 * ("1e-7" is "0.0000001", "1e21" is "1" and 21 zeros) and the fraction cut to MANA's 18 digits. Nothing is rounded.
 */
function plainDecimal(amount: number): string {
  const text = String(amount);
  const exponent = /^(\d+)(?:\.(\d+))?e([+-]\d+)$/.exec(text);
  let whole: string;
  let fraction: string;
  if (exponent) {
    const digits = exponent[1]! + (exponent[2] ?? "");
    const point = exponent[1]!.length + Number(exponent[3]);
    if (point <= 0) {
      whole = "0";
      fraction = "0".repeat(-point) + digits;
    } else if (point >= digits.length) {
      whole = digits + "0".repeat(point - digits.length);
      fraction = "";
    } else {
      whole = digits.slice(0, point);
      fraction = digits.slice(point);
    }
  } else {
    const dot = text.indexOf(".");
    whole = dot < 0 ? text : text.slice(0, dot);
    fraction = dot < 0 ? "" : text.slice(dot + 1);
  }
  fraction = fraction.slice(0, 18);
  return fraction ? `${whole}.${fraction}` : whole;
}

/**
 * The MANA an order bought, as the buyer receives it: grouped and floored to the cent, never rounded up ("12.341" reads
 * "12.34", "29.9999997" reads "29.99", and "12.35" stays "12.35"). The amount goes through its shortest decimal text,
 * cut and never rounded, so neither a binary float nor a rounding step can add or drop a cent. Null for anything that
 * isn't a positive finite amount of at least one wei (1e-18 MANA): less than that is no MANA, so it has no figure.
 */
export function transakManaFigure(amount: number): string | null {
  if (!Number.isFinite(amount) || amount <= 0) return null;
  const wei = parseManaInput(plainDecimal(amount));
  return wei === null ? null : formatMana(wei, { group: true, decimals: 2 });
}
