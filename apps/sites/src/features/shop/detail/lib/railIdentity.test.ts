import { describe, expect, it } from "vitest";

import { railIdentity } from "./railIdentity";
import { encodeTokenId } from "@shop/detail/lib/token-id";

const ON_POLYGON = { chainId: 137, network: "MATIC" };
const ON_ETHEREUM = { chainId: 1, network: "ETHEREUM" };

describe("the related rail's anchor", () => {
  it("takes the network from the shown row before the navigation's or the metadata's", () => {
    expect(railIdentity({ routeItemId: "3", routeTokenId: null, shown: [ON_ETHEREUM], passed: ON_POLYGON, meta: ON_POLYGON })).toEqual({ network: "ETHEREUM", itemId: "3" });
    expect(railIdentity({ routeItemId: "3", routeTokenId: null, shown: [null], passed: ON_ETHEREUM, meta: ON_POLYGON })).toEqual({ network: "ETHEREUM", itemId: "3" });
    expect(railIdentity({ routeItemId: "3", routeTokenId: null, shown: [null], passed: null, meta: { network: "ETHEREUM" } })).toEqual({ network: "ETHEREUM", itemId: "3" });
  });

  it("reads each row's chain before its network's name", () => {
    expect(railIdentity({ routeItemId: "3", routeTokenId: null, shown: [{ chainId: 1, network: "MATIC" }], passed: null, meta: null }).network).toBe("ETHEREUM");
  });

  it("names no network while no row does", () => {
    expect(railIdentity({ routeItemId: "3", routeTokenId: null, shown: [null], passed: null, meta: null })).toEqual({ network: undefined, itemId: "3" });
  });

  it("takes a token's item from its row, and derives it from the token ID only for a Polygon (collections-v2) token", () => {
    const v2 = encodeTokenId("7", "42");
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [{ ...ON_ETHEREUM, itemId: "7" }, null], passed: null, meta: null }).itemId).toBe("7");
    expect(railIdentity({ routeItemId: null, routeTokenId: v2, shown: [null, null], passed: ON_POLYGON, meta: null }).itemId).toBe("7");
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [null, null], passed: ON_ETHEREUM, meta: null }).itemId).toBeNull();
    expect(railIdentity({ routeItemId: null, routeTokenId: v2, shown: [null, null], passed: null, meta: null })).toEqual({ network: undefined, itemId: null });
  });

  it("takes a token's item only from a row on the anchor's network", () => {
    // An Ethereum token with no item, and a Polygon card for token 42 of item 9 at the same address: no item, so the
    // read waits rather than pairing Ethereum with the Polygon token's item.
    const shownWithoutItem = { ...ON_ETHEREUM, itemId: null };
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [shownWithoutItem, null], passed: { ...ON_POLYGON, itemId: "9" }, meta: null })).toEqual({ network: "ETHEREUM", itemId: null });
    // The same with a resale row on Polygon.
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [shownWithoutItem, { ...ON_POLYGON, itemId: "9" }], passed: null, meta: null })).toEqual({ network: "ETHEREUM", itemId: null });
    // A row that names no network isn't established on Ethereum either.
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [shownWithoutItem, { itemId: "9" }], passed: null, meta: null }).itemId).toBeNull();
    // An Ethereum card or resale for the token is a fallback that holds.
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [shownWithoutItem, null], passed: { ...ON_ETHEREUM, itemId: "7" }, meta: null })).toEqual({ network: "ETHEREUM", itemId: "7" });
    expect(railIdentity({ routeItemId: null, routeTokenId: "42", shown: [shownWithoutItem, { ...ON_ETHEREUM, itemId: "7" }], passed: null, meta: null })).toEqual({ network: "ETHEREUM", itemId: "7" });
  });
});
