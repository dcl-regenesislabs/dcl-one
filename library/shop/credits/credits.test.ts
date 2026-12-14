// What the credit authorization helpers send: the line's whole quoted price, and a Credits part only when one is asked
// for, on the single route and on a one-line group alike.

import { reviewAttempt } from "../model/review";
import { describe, expect, it } from "vitest";

import { createShopClient, type ShopClient } from "../api/shop";
import { authorizeUsdCredit, authorizeUsdCreditGroup, cardPurchasesOf, cardRefusal, decodeUserCredits, getUsdBalance } from "./credits";
import { ShopApiError } from "../api/client";

const ITEM = { contractAddress: "0x00000000000000000000000000000000000000c1", itemId: "7" };

function client() {
  const sent: { route: "single" | "group"; body: unknown; metadata?: unknown }[] = [];
  const signed = (o?: { metadata?: unknown }) => (o?.metadata ? { metadata: o.metadata } : {});
  const stub = {
    authorizations: {
      authorize: async (body: unknown, o?: { metadata?: unknown }) => (sent.push({ route: "single", body, ...signed(o) }), {}),
      authorizeGroup: async (body: unknown, o?: { metadata?: unknown }) => (sent.push({ route: "group", body, ...signed(o) }), {}),
    },
  } as unknown as ShopClient;
  return { stub, sent };
}

describe("authorizing a credit", () => {
  it("the single route sends the whole price, and the Credits part only when asked", async () => {
    const { stub, sent } = client();
    await authorizeUsdCredit(115, { item: ITEM, creditsCents: 50 }, stub, reviewAttempt());
    await authorizeUsdCredit(115, { item: ITEM }, stub, reviewAttempt());
    expect(sent.map((s) => s.body)).toEqual([
      { usdPriceCents: 115, ...ITEM, creditsCents: 50, source: "website" },
      { usdPriceCents: 115, ...ITEM, source: "website" },
    ]);
  });

  it("a Credits part is sent with its session signed, on both routes; a whole price needs none", async () => {
    const { stub, sent } = client();
    await authorizeUsdCredit(115, { item: ITEM, creditsCents: 50, session: { walletKind: "web3" } }, stub, reviewAttempt());
    await authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], "client", stub, reviewAttempt(), { walletKind: "web3" });
    await authorizeUsdCredit(115, { item: ITEM }, stub, reviewAttempt());
    expect(sent.map((s) => s.metadata ?? null)).toEqual([{ walletKind: "web3" }, { walletKind: "web3" }, null]);
  });

  it("a one-line group carries its line's Credits part to the batch route", async () => {
    const { stub, sent } = client();
    await authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], "client", stub, reviewAttempt());
    expect(sent).toEqual([{ route: "group", body: { items: [{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], source: "client" } }]);
  });
});

describe("naming the purchase a credit is for (operationId)", () => {
  const OP = "0b5c2f4e-8a1d-4c3b-9e7f-1a2b3c4d5e6f";
  const ITEM2 = { contractAddress: "0x00000000000000000000000000000000000000c2", itemId: "9" };

  it("goes at the top level of the batch body, beside items kept in the order given, unit by unit", async () => {
    const { stub, sent } = client();
    const units = [
      { usdPriceCents: 115, ...ITEM },
      { usdPriceCents: 115, ...ITEM },
      { usdPriceCents: 40, ...ITEM2 },
    ];
    await authorizeUsdCreditGroup(units, "website", stub, reviewAttempt(), undefined, { operationId: OP });
    expect(sent).toEqual([{ route: "group", body: { items: units, source: "website", operationId: OP } }]);
    // No line carries it: the node digests the lines apart from the id.
    expect((sent[0]!.body as { items: object[] }).items.every((l) => !("operationId" in l))).toBe(true);
  });

  it("goes beside a split's Credits part with its session still signed", async () => {
    const { stub, sent } = client();
    await authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], "website", stub, reviewAttempt(), { walletKind: "web3" }, { operationId: OP });
    expect(sent).toEqual([{ route: "group", body: { items: [{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], source: "website", operationId: OP }, metadata: { walletKind: "web3" } }]);
  });

  it("goes at the top level of the single route's body, which is the line itself", async () => {
    const { stub, sent } = client();
    await authorizeUsdCredit(115, { item: ITEM, named: { operationId: OP } }, stub, reviewAttempt());
    expect(sent).toEqual([{ route: "single", body: { usdPriceCents: 115, ...ITEM, source: "website", operationId: OP } }]);
  });

  it("refuses an id that isn't a UUID before anything is signed or sent, on both routes", async () => {
    for (const bad of ["", "not-a-uuid", `${OP}0`]) {
      const { stub, sent } = client();
      await expect(authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM }], "website", stub, reviewAttempt(), undefined, { operationId: bad })).rejects.toThrow(/UUID/);
      await expect(authorizeUsdCredit(115, { item: ITEM, named: { operationId: bad } }, stub, reviewAttempt())).rejects.toThrow(/UUID/);
      expect(sent).toEqual([]);
    }
  });

  it("hands the caller's last check to the client beside the signed session", async () => {
    const seen: unknown[] = [];
    const stub = {
      authorizations: {
        authorizeGroup: async (_body: unknown, o?: { metadata?: unknown; beforeSend?: unknown }) => (seen.push([o?.metadata ?? null, typeof o?.beforeSend]), {}),
        authorize: async (_body: unknown, o?: { metadata?: unknown; beforeSend?: unknown }) => (seen.push([o?.metadata ?? null, typeof o?.beforeSend]), {}),
      },
    } as unknown as ShopClient;
    const beforeSend = () => {};
    await authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM, creditsCents: 50 }], "website", stub, reviewAttempt(), { walletKind: "web3" }, { operationId: OP, beforeSend });
    await authorizeUsdCredit(115, { item: ITEM, named: { operationId: OP, beforeSend } }, stub, reviewAttempt());
    expect(seen).toEqual([
      [{ walletKind: "web3" }, "function"],
      [null, "function"],
    ]);
  });

  it("never sends a named authorization whose confirmation ended while it was signed, called directly, on both routes", async () => {
    for (const route of ["group", "single"] as const) {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => (release = resolve));
      let sent = 0;
      const client = createShopClient({
        base: "https://node.test",
        mode: "canonical",
        transport: async () => (sent++, { status: 200, body: "{}" }),
        signer: { address: "0x" + "b".repeat(40), sign: async () => (await gate, { "x-identity-auth-chain-0": "fake" }) },
      });
      const review = reviewAttempt();
      const call =
        route === "group"
          ? authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM }], "website", client, review, undefined, { operationId: OP })
          : authorizeUsdCredit(115, { item: ITEM, named: { operationId: OP } }, client, review);
      review.revoke();
      release();
      await expect(call).rejects.toThrow();
      expect(sent).toBe(0);
    }
  });

  it("leaves both bodies exactly as before when no purchase is named", async () => {
    const { stub, sent } = client();
    await authorizeUsdCreditGroup([{ usdPriceCents: 115, ...ITEM }], "website", stub, reviewAttempt());
    await authorizeUsdCredit(115, { item: ITEM }, stub, reviewAttempt());
    expect(sent.map((s) => s.body)).toEqual([{ items: [{ usdPriceCents: 115, ...ITEM }], source: "website" }, { usdPriceCents: 115, ...ITEM, source: "website" }]);
  });
});

describe("the card switch the credits read carries (cardPurchases)", () => {
  const read = (body: unknown) => ({ credits: { balance: async () => body } }) as unknown as ShopClient;

  it("reads each answer the node gives, a node without the switch as open, and anything else as paused", () => {
    expect(decodeUserCredits({}).cardPurchases).toBe("open");
    expect(decodeUserCredits({ cardPurchases: "open" }).cardPurchases).toBe("open");
    expect(decodeUserCredits({ cardPurchases: "paused" }).cardPurchases).toBe("paused");
    for (const unknown of ["not-allowed", "limited", "OPEN", null, true, 1]) expect(decodeUserCredits({ cardPurchases: unknown }).cardPurchases).toBe("paused");
  });

  it("rides on the balance, with or without a usd block, and is unknown until the read lands", async () => {
    const paused = await getUsdBalance("0xa", read({ usd: { balanceCents: 1234 }, cardPurchases: "paused" }));
    expect(paused).toMatchObject({ credits: 123, cardPurchases: "paused" });
    expect(cardPurchasesOf(paused)).toBe("paused");
    const empty = await getUsdBalance("0xa", read({ cardPurchases: "paused" }));
    expect(empty).toMatchObject({ credits: 0, cardPurchases: "paused" });
    expect(cardPurchasesOf(await getUsdBalance("0xa", read({ usd: { balanceCents: 0 } })))).toBe("open");
    expect(cardPurchasesOf(undefined)).toBeUndefined();
  });

  it("names the node's refusal of a pack order by its code alone", () => {
    const refused = (code: string) => new ShopApiError("refused", 403, "/shop-api/v1/pack-orders", { code }, code);
    expect(cardRefusal(refused("CARD_PURCHASES_PAUSED"))).toBe("paused");
    expect(cardRefusal(refused("CARD_PURCHASES_NOT_ALLOWED"))).toBeNull();
    expect(cardRefusal(refused("NEW_ACCOUNT_CARD_LIMIT"))).toBeNull();
    expect(cardRefusal(new Error("card purchases are paused"))).toBeNull();
    expect(cardRefusal(null)).toBeNull();
  });
});
