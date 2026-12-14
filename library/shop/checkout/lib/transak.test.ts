import { describe, expect, it } from "vitest";

import { isTransakAwaitingPayment, isTransakOrderId, readTransakMessage, transakManaFigure, transakOrderReadRetry, transakOutcome } from "./transak";

describe("transakOutcome", () => {
  it("reads every status still in flight as pending, an unknown one included", () => {
    for (const status of ["AWAITING_PAYMENT_FROM_USER", "PAYMENT_DONE_MARKED_BY_USER", "PROCESSING", "PENDING_DELIVERY_FROM_TRANSAK", "ON_HOLD_PENDING_DELIVERY_FROM_TRANSAK", "NEW_STATUS", undefined])
      expect(transakOutcome(status)).toBe("pending");
  });

  it("reads the ends as the buyer sees them: an expired order failed", () => {
    expect(transakOutcome("COMPLETED")).toBe("completed");
    expect(transakOutcome("REFUNDED")).toBe("refunded");
    expect(transakOutcome("CANCELLED")).toBe("cancelled");
    expect(transakOutcome("FAILED")).toBe("failed");
    expect(transakOutcome("EXPIRED")).toBe("failed");
  });
});

describe("isTransakOrderId", () => {
  it("accepts only the ids the node's order read accepts", () => {
    expect(isTransakOrderId("2b6c1c1f-8d6d-4f4a-9a0b-3e1f2d6c7a8b")).toBe(true);
    expect(isTransakOrderId("")).toBe(false);
    expect(isTransakOrderId("a/b")).toBe(false);
    expect(isTransakOrderId("x".repeat(65))).toBe(false);
    expect(isTransakOrderId(42)).toBe(false);
  });
});

describe("readTransakMessage", () => {
  it("reads the order events, with the order as data or wrapped in status", () => {
    expect(readTransakMessage({ event_id: "TRANSAK_ORDER_CREATED", data: { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER", cryptoAmount: 512.5, network: "polygon" } })).toEqual({
      kind: "order-created",
      order: { id: "o-1", status: "AWAITING_PAYMENT_FROM_USER", cryptoAmount: 512.5, network: "polygon" },
    });
    expect(readTransakMessage({ event_id: "TRANSAK_ORDER_SUCCESSFUL", data: { status: { id: "o-1", status: "PROCESSING" } } })).toEqual({
      kind: "order-successful",
      order: { id: "o-1", status: "PROCESSING", cryptoAmount: undefined, network: undefined },
    });
    expect(readTransakMessage({ event_id: "TRANSAK_ORDER_FAILED", data: {} })).toEqual({ kind: "order-failed", order: null });
    expect(readTransakMessage({ event_id: "TRANSAK_ORDER_CANCELLED", data: { id: "bad/id" } })).toEqual({ kind: "order-cancelled", order: null });
  });

  it("reads the widget's close, and nothing else", () => {
    expect(readTransakMessage({ event_id: "TRANSAK_WIDGET_CLOSE" })).toEqual({ kind: "closed" });
    expect(readTransakMessage({ event_id: "TRANSAK_WIDGET_INITIALISED" })).toBeNull();
    expect(readTransakMessage({ type: "webpackOk" })).toBeNull();
    expect(readTransakMessage("TRANSAK_WIDGET_CLOSE")).toBeNull();
    expect(readTransakMessage(null)).toBeNull();
  });
});

describe("transakOrderReadRetry", () => {
  it("stops on the refusals asking again can't fix", () => {
    for (const status of [400, 401, 403, 404]) expect(transakOrderReadRetry(status, 1, 5_000)).toEqual({ kind: "stop" });
  });

  it("backs off on network errors and server failures, up to a minute between reads", () => {
    expect(transakOrderReadRetry(null, 1, 5_000)).toEqual({ kind: "retry", delayMs: 10_000 });
    expect(transakOrderReadRetry(503, 2, 5_000)).toEqual({ kind: "retry", delayMs: 20_000 });
    expect(transakOrderReadRetry(502, 3, 5_000)).toEqual({ kind: "retry", delayMs: 40_000 });
    expect(transakOrderReadRetry(429, 4, 5_000)).toEqual({ kind: "retry", delayMs: 60_000 });
    expect(transakOrderReadRetry(500, 40, 5_000)).toEqual({ kind: "retry", delayMs: 60_000 });
  });
});

describe("isTransakAwaitingPayment", () => {
  it("is true only before the buyer paid", () => {
    expect(isTransakAwaitingPayment("AWAITING_PAYMENT_FROM_USER")).toBe(true);
    expect(isTransakAwaitingPayment(undefined)).toBe(true);
    for (const status of ["PAYMENT_DONE_MARKED_BY_USER", "PROCESSING", "PENDING_DELIVERY_FROM_TRANSAK", "COMPLETED"]) expect(isTransakAwaitingPayment(status)).toBe(false);
  });
});

describe("transakManaFigure", () => {
  it("floors the MANA received to the cent, groups it, and never rounds it up", () => {
    expect(transakManaFigure(12.35)).toBe("12.35");
    expect(transakManaFigure(12.341)).toBe("12.34");
    expect(transakManaFigure(12.349999)).toBe("12.34");
    expect(transakManaFigure(8000)).toBe("8,000");
    expect(transakManaFigure(512.5)).toBe("512.5");
    expect(transakManaFigure(0.004)).toBe("0");
  });

  it("cuts the decimal text, never rounding it up to the next cent", () => {
    expect(transakManaFigure(29.9999997)).toBe("29.99");
    expect(transakManaFigure(12.3499996)).toBe("12.34");
    expect(transakManaFigure(0.30000000000000004)).toBe("0.3");
  });

  it("expands an exponent from its digits: a sub-cent amount reads 0, a huge one is grouped in full", () => {
    expect(transakManaFigure(1e-7)).toBe("0");
    expect(transakManaFigure(1e21)).toBe("1,000,000,000,000,000,000,000");
    expect(transakManaFigure(1.5e-7)).toBe("0");
    expect(transakManaFigure(2.5e21)).toBe("2,500,000,000,000,000,000,000");
  });

  it("is null for anything but a positive finite amount", () => {
    for (const amount of [0, -1, Number.NaN, Number.POSITIVE_INFINITY]) expect(transakManaFigure(amount)).toBeNull();
  });

  it("is null below one wei, which is no MANA, and reads 0 from one wei up to a cent", () => {
    for (const amount of [1e-19, 9e-19, Number.MIN_VALUE]) expect(transakManaFigure(amount)).toBeNull();
    expect(transakManaFigure(1e-18)).toBe("0");
  });
});
