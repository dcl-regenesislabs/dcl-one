import { describe, expect, it } from "vitest";

import { unifiedListingToItem } from "@shop/discovery/api";
import { COLLECTION, PRIMARY_WEARABLE, STORE_EMOTE } from "../fixtures";
import { parseOutfit, resolveOutfitItem, toggleOutfitItem } from "./outfits";

// Item 7 on Polygon, and the Ethereum item at the same address and ID.
const polygon = unifiedListingToItem(PRIMARY_WEARABLE, false);
const ethereum = { ...polygon, id: "ethereum-7", chainId: 1, network: "ETHEREUM" };
const ref = { contractAddress: COLLECTION, itemId: "7" };

describe("an outfit's item reference", () => {
  it("names the item on its network when it has one", () => {
    expect(resolveOutfitItem({ ...ref, network: "ETHEREUM" }, [polygon, ethereum])).toBe(ethereum);
    expect(resolveOutfitItem({ ...ref, network: "MATIC" }, [polygon, ethereum])).toBe(polygon);
    expect(resolveOutfitItem({ ...ref, network: "ETHEREUM" }, [polygon])).toBeNull();
  });

  it("saved without a network, names the only item there is, and neither of two", () => {
    expect(resolveOutfitItem(ref, [polygon])).toBe(polygon);
    expect(resolveOutfitItem({ ...ref, itemId: "07" }, [polygon])).toBe(polygon);
    expect(resolveOutfitItem(ref, [polygon, ethereum])).toBe("ambiguous");
    expect(resolveOutfitItem({ ...ref, contractAddress: "0x00000000000000000000000000000000000000bb" }, [polygon])).toBeNull();
  });

  it("is read with its network when the outfit names one, and without it otherwise", () => {
    const parsed = parseOutfit({ id: "o", name: "Look", items: [{ ...ref, network: "ETHEREUM" }, { ...ref, itemId: "8", network: "POLYGON" }, ref] });
    expect(parsed?.items).toEqual([{ ...ref, network: "ETHEREUM" }, { ...ref, itemId: "8" }, ref]);
  });

  it("keeps the picked item's network", () => {
    expect(toggleOutfitItem([], ethereum, new Map())).toEqual([{ contractAddress: COLLECTION.toLowerCase(), itemId: "7", network: "ETHEREUM" }]);
    const emote = unifiedListingToItem(STORE_EMOTE, false);
    expect(toggleOutfitItem([], emote, new Map())).toEqual([{ contractAddress: COLLECTION.toLowerCase(), itemId: STORE_EMOTE.itemId, network: "MATIC" }]);
  });
});
