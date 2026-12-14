import { describe, expect, it, vi } from "vitest";

import { createShopClient, type ShopClient } from "@shop/api/shop";

const clients = vi.hoisted(() => ({ unsigned: null as ShopClient | null }));
vi.mock("../auth/shop-client", () => ({ sitesUnsignedShopClient: () => clients.unsigned }));

import { probeBuyManaByCard, transakAvailabilityQuery } from "./transak";

/** A Shop client whose availability read answers `status`, or fails before any answer. */
function node(answer: { status: number } | "unreachable"): ShopClient {
  return createShopClient({
    base: "http://shop.test",
    mode: "canonical",
    signer: null,
    transport: async (request) => {
      if (new URL(request.url).pathname !== "/shop-api/v1/transak/orders/availability") throw new Error(`Unexpected request: ${request.url}`);
      if (answer === "unreachable") throw new TypeError("Failed to fetch");
      return { status: answer.status, body: JSON.stringify({ error: "x" }) };
    },
  });
}

describe("probeBuyManaByCard", () => {
  it("is on only when the node refuses an unsigned order read (set up), and off on 503 or an older node's 404", async () => {
    clients.unsigned = node({ status: 401 });
    await expect(probeBuyManaByCard()).resolves.toBe(true);
    clients.unsigned = node({ status: 503 });
    await expect(probeBuyManaByCard()).resolves.toBe(false);
    clients.unsigned = node({ status: 404 });
    await expect(probeBuyManaByCard()).resolves.toBe(false);
  });

  it("gives no answer on a failure that may pass, so the read is tried again instead of keeping off", async () => {
    clients.unsigned = node({ status: 502 });
    await expect(probeBuyManaByCard()).rejects.toBeTruthy();
    clients.unsigned = node({ status: 429 });
    await expect(probeBuyManaByCard()).rejects.toBeTruthy();
    clients.unsigned = node("unreachable");
    await expect(probeBuyManaByCard()).rejects.toBeTruthy();
  });

  it("is kept ten minutes under one key, and retried on a failure", () => {
    const query = transakAvailabilityQuery();
    expect(query.queryKey).toEqual(["transak", "availability"]);
    expect(query.staleTime).toBe(10 * 60_000);
    expect(query.retry).toBe(2);
  });
});
