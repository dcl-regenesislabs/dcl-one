import { describe, expect, it } from "vitest";

import type { CatalogItem } from "./catalogItem";
import { outfitItemKey, outfitRefKey, outfitRefOf, parseOutfitItemRef, resolveOutfitItems, type OutfitItemRef } from "./outfitRef";

const CONTRACT = "0x00000000000000000000000000000000000000aa";
// Item 7 on Polygon, and the Ethereum item at the same address and ID.
const polygon = { id: `${CONTRACT}-7`, contractAddress: CONTRACT, itemId: "7", chainId: 137, network: "MATIC" } as CatalogItem;
const ethereum = { ...polygon, chainId: 1, network: "ETHEREUM" } as CatalogItem;
const boots = { ...polygon, id: `${CONTRACT}-8`, itemId: "8" } as CatalogItem;
const at = (itemId: string, network?: OutfitItemRef["network"]): OutfitItemRef => ({ contractAddress: CONTRACT.toUpperCase().replace("0X", "0x"), itemId, ...(network ? { network } : {}) });

describe("an outfit item reference's keys", () => {
  it("reads both networks' rows by one catalogue ID, its item ID without padding", () => {
    expect(outfitItemKey(at("007", "ETHEREUM"))).toBe(`${CONTRACT}-7`);
    expect(outfitItemKey(at("7"))).toBe(outfitItemKey(at("7", "MATIC")));
  });

  it("tells the networks apart, and a reference without one from both", () => {
    const keys = [at("7"), at("7", "MATIC"), at("7", "ETHEREUM")].map(outfitRefKey);
    expect(new Set(keys).size).toBe(3);
    expect(outfitRefKey(at("07", "MATIC"))).toBe(outfitRefKey(at("7", "MATIC")));
    expect(outfitRefKey(outfitRefOf(ethereum)!)).toBe(outfitRefKey(at("7", "ETHEREUM")));
  });

  it("keeps a stored reference's network only when it is one of the two", () => {
    expect(parseOutfitItemRef({ contractAddress: CONTRACT, itemId: "7", network: "MATIC" })).toEqual({ contractAddress: CONTRACT, itemId: "7", network: "MATIC" });
    expect(parseOutfitItemRef({ contractAddress: CONTRACT, itemId: "7", network: "POLYGON" })).toEqual({ contractAddress: CONTRACT, itemId: "7" });
    expect(parseOutfitItemRef({ contractAddress: CONTRACT })).toBeNull();
    expect(parseOutfitItemRef(null)).toBeNull();
  });
});

describe("an outfit's items", () => {
  it("are each reference's own item, the named network's over the twin listed first", () => {
    expect(resolveOutfitItems([at("7", "ETHEREUM"), at("8")], [polygon, ethereum, boots])).toEqual([ethereum, boots]);
    expect(resolveOutfitItems([at("7", "MATIC")], [ethereum, polygon])).toEqual([polygon]);
  });

  it("leave out a reference that names no item, or one without a network when both networks have it", () => {
    expect(resolveOutfitItems([at("7", "ETHEREUM"), at("8")], [polygon, boots])).toEqual([boots]);
    expect(resolveOutfitItems([at("7"), at("8")], [polygon, ethereum, boots])).toEqual([boots]);
  });

  it("hold an item once however many references name it", () => {
    // Saved without a network, and named: with only the Polygon item, both are it.
    expect(resolveOutfitItems([at("7"), at("07", "MATIC")], [polygon])).toEqual([polygon]);
  });
});
