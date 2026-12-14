import { describe, expect, it } from "vitest";

import type { CartLine, PurchaseOffer } from "@shop/model/purchase";
import { BOOK, creatorOrder, storeMint, storePrice, wearableResale, web2 } from "@shop/payment/fixtures";
import { chainContracts } from "../chain/contracts";
import { purchaseIntent, purchaseUnits } from "./intent";

const session = web2();

/** A cart line for `offer`, naming `tradeId` when it buys a listing. */
function lineFor(offer: PurchaseOffer, id: string, opts: { tradeId?: string; quantity?: number; method?: "credits" | "mana" } = {}): CartLine {
  return {
    id,
    asset: offer.asset,
    listing: opts.tradeId ? { tradeId: opts.tradeId } : {},
    display: { name: id },
    seen: offer,
    quantity: opts.quantity ?? 1,
    method: opts.method ?? "credits",
  } as unknown as CartLine;
}

const keyOf = (offer: PurchaseOffer, method: "credits" | "mana") => offer.settlement.find((s) => s.method === method)!.key;

describe("the units a reviewed group confirms", () => {
  it("are each line's quantity of its item, at its offer's quote in the group's method", () => {
    const offer = storeMint(session);
    const units = purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a", { quantity: 3 }), offer }] });
    expect(units).toHaveLength(3);
    expect(units[0]).toMatchObject({ venue: "store", contract: BOOK.store.contract.toLowerCase(), asset: { kind: "item", itemId: 7n }, method: "credits", quote: { method: "credits" }, manaFromWallet: 0n });
  });

  it("carry the offer's MANA quote, which holds a MANA price that Credits alone pay", () => {
    const offer = storeMint(session);
    const [unit] = purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a"), offer }] });
    expect(unit!.manaQuote).toEqual({ method: "mana", amount: storePrice("wearable") });
    const credited = { ...offer, quotes: offer.quotes.filter((q) => q.method === "credits") };
    expect(purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a"), offer: credited }] })[0]!.manaQuote).toBeNull();
  });

  it("are one for a token line, whatever its quantity says: a token settles once", () => {
    const resale = wearableResale(session);
    const priced = [{ line: lineFor(resale, "r", { tradeId: "trade-resale-1", method: "mana", quantity: 3 }), offer: resale }];
    expect(purchaseUnits({ key: keyOf(resale, "mana"), priced })).toHaveLength(1);
  });

  it("carry a listing's token, its Credits quote for a USD price, and its coupon", () => {
    const resale = wearableResale(session);
    const [unit] = purchaseUnits({ key: keyOf(resale, "mana"), priced: [{ line: lineFor(resale, "r", { tradeId: "trade-resale-1", method: "mana" }), offer: resale }] });
    expect(unit).toMatchObject({ venue: "market", asset: { kind: "token", tokenId: 42n }, method: "mana", quote: { method: "mana" }, usdQuote: null, coupon: null });
    const discounted = creatorOrder(session, "wearable", 100_000);
    const [order] = purchaseUnits({ key: keyOf(discounted, "credits"), priced: [{ line: lineFor(discounted, "c", { tradeId: "trade-creator-1" }), offer: discounted }] });
    expect(order).toMatchObject({ asset: { kind: "item" }, usdQuote: { method: "credits" }, coupon: { couponAddress: discounted.coupon!.couponAddress.toLowerCase(), discountPpm: 100_000 } });
  });

  it("pay the split line by its MANA quote, its wallet's part the confirmed gap", () => {
    const offer = storeMint(session);
    const [unit] = purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a"), offer }] }, { lineId: "a", manaWei: 5n });
    expect(unit).toMatchObject({ method: "split", quote: { method: "mana" }, manaFromWallet: 5n });
  });

  it("are none for a split line of more than one unit: its gap is one payment, for one unit", () => {
    const offer = storeMint(session);
    const priced = [{ line: lineFor(offer, "a", { quantity: 2 }), offer }];
    expect(purchaseUnits({ key: keyOf(offer, "credits"), priced }, { lineId: "a", manaWei: 5n })).toEqual([]);
    expect(purchaseUnits({ key: keyOf(offer, "credits"), priced })).toHaveLength(2);
  });

  it("are none for a line with no offer or no quote in the method, or a group that settles no store or listing", () => {
    const offer = storeMint(session);
    expect(purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a"), offer: null }] })).toEqual([]);
    expect(purchaseUnits({ key: keyOf(offer, "credits"), priced: [{ line: lineFor(offer, "a"), offer: { ...offer, quotes: [] } }] })).toEqual([]);
    const one = { ...keyOf(offer, "credits"), call: { kind: "one" } } as never;
    expect(purchaseUnits({ key: one, priced: [{ line: lineFor(offer, "a"), offer }] })).toEqual([]);
  });

  it("of the chain's groups only, through the chain's CreditsManager", () => {
    const offer = storeMint(session);
    const key = keyOf(offer, "credits");
    // The account as a wallet may spell it: the intent holds it lowercase.
    const intent = purchaseIntent(`0x${BOOK.buyer.slice(2).toUpperCase()}`, key.chainId, [
      { key, priced: [{ line: lineFor(offer, "a"), offer }] },
      { key: { ...key, chainId: 1 } as never, priced: [{ line: lineFor(offer, "b"), offer }] },
    ]);
    expect(intent).toMatchObject({ kind: "purchase", account: BOOK.buyer.toLowerCase(), chainId: key.chainId, manager: chainContracts(key.chainId)!.creditsManager!.address });
    expect(intent.units).toHaveLength(1);
  });
});
