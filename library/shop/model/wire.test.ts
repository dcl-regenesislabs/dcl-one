// The offer wire keeps what the server says about a line's split: an offer the node would authorize a Credits part for
// says so, any other does not, and the cart's stored copy keeps it.

import { describe, expect, it } from "vitest";

import { creatorOrder, storeMint, web3 } from "../payment/fixtures";
import { decodePurchaseOffer, decodeQuote, encodePurchaseOffer, encodeQuote } from "./wire";

describe("an offer's split", () => {
  it("a splittable offer is decoded as one, any other is not, and the stored copy keeps it", () => {
    const mint = storeMint(web3());
    const pegged = creatorOrder(web3());
    expect(mint.splittable).toBe(true);
    expect(pegged.splittable).toBeUndefined();
    const wire = (o: unknown) => JSON.parse(JSON.stringify(o, (_k, v) => (typeof v === "bigint" ? v.toString() : v)));
    expect(decodePurchaseOffer(wire(encodePurchaseOffer(mint)))?.splittable).toBe(true);
    expect(decodePurchaseOffer(wire(encodePurchaseOffer(pegged)))).not.toHaveProperty("splittable");
    expect(decodePurchaseOffer({ ...wire(encodePurchaseOffer(pegged)), splittable: "yes" })).not.toHaveProperty("splittable");
  });
});

describe("a MANA quote's USD price", () => {
  // The bodies `a_mana_quote_carries_a_usd_price_only_when_it_has_one` (services/catalyst/shop/src/mana/wire.rs) asserts.
  const PEGGED = { method: "mana", amount: "2469000000000000000", usdCents: 124 };
  const IN_MANA = { method: "mana", amount: "2469000000000000000" };

  it("is read from a USD-pegged trade's quote, and the stored copy keeps it", () => {
    const quote = decodeQuote(PEGGED);
    expect(quote).toEqual({ method: "mana", amount: 2_469_000_000_000_000_000n, usdCents: 124 });
    expect(decodeQuote(JSON.parse(JSON.stringify(encodeQuote(quote!))))).toEqual(quote);
  });

  it("is absent from a price set in MANA, which keeps its earlier shape", () => {
    const quote = decodeQuote(IN_MANA);
    expect(quote).toEqual({ method: "mana", amount: 2_469_000_000_000_000_000n });
    expect(quote).not.toHaveProperty("usdCents");
    expect(encodeQuote(quote!)).toEqual(IN_MANA);
  });

  it("that doesn't parse leaves no quote", () => {
    for (const usdCents of ["124", -1, 1.5, null]) expect(decodeQuote({ ...IN_MANA, usdCents })).toBeNull();
  });
});
