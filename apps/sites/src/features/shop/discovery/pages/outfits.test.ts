import { describe, expect, it } from "vitest";

import { unifiedListingToItem } from "@shop/discovery/api";
import { COLLECTION, PRIMARY_WEARABLE, STORE_EMOTE } from "../fixtures";
import { outfitRefKey, parseOutfit, parseOutfitImport, resolveOutfitItem, toggleOutfitItem, type OutfitItemRef } from "./outfits";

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

describe("an outfit with both networks' items at one address", () => {
  // The twins in different slots: the Polygon item is an upper body, the Ethereum one a hat.
  const shirt = { ...polygon, wearableCategory: "upper_body" };
  const hat = { ...ethereum, wearableCategory: "hat" };
  const shirtRef: OutfitItemRef = { contractAddress: COLLECTION.toLowerCase(), itemId: "7", network: "MATIC" };
  const hatRef: OutfitItemRef = { contractAddress: COLLECTION.toLowerCase(), itemId: "7", network: "ETHEREUM" };
  const resolved = (refs: OutfitItemRef[]) => new Map(refs.map((r) => [outfitRefKey(r), resolveOutfitItem(r, [shirt, hat]) as typeof shirt]));

  it("takes the other network's item in as a second item, and removes only the one picked again", () => {
    const withHat = toggleOutfitItem([], hat, new Map());
    expect(withHat).toEqual([hatRef]);
    const both = toggleOutfitItem(withHat, shirt, resolved(withHat));
    expect(both).toEqual([hatRef, shirtRef]);
    expect(toggleOutfitItem(both, shirt, resolved(both))).toEqual([hatRef]);
    expect(toggleOutfitItem(both, hat, resolved(both))).toEqual([shirtRef]);
  });

  it("still replaces the item in the picked one's slot", () => {
    const otherHat = { ...hat, id: "0xother-1", contractAddress: "0x00000000000000000000000000000000000000bb", itemId: "1" };
    const otherRef: OutfitItemRef = { contractAddress: "0x00000000000000000000000000000000000000bb", itemId: "1", network: "ETHEREUM" };
    const map = new Map([[outfitRefKey(otherRef), otherHat]]);
    expect(toggleOutfitItem([otherRef], hat, map)).toEqual([hatRef]);
  });

  it("names the picked item in place of a reference saved without a network for its contract and ID", () => {
    const bare: OutfitItemRef = { contractAddress: COLLECTION.toLowerCase(), itemId: "7" };
    // Ambiguous, so it resolves to nothing: picking either twin replaces it with the named one.
    expect(toggleOutfitItem([bare], shirt, new Map())).toEqual([shirtRef]);
    // Resolved to the Polygon item (the only one): picking it again removes it.
    expect(toggleOutfitItem([bare], shirt, new Map([[outfitRefKey(bare), shirt]]))).toEqual([]);
  });

  it("imports a Polygon URN as the Polygon item, which an Ethereum twin alone doesn't stand in for", () => {
    const link = `?urn=urn:decentraland:matic:collections-v2:${COLLECTION.toLowerCase()}:7&urn=urn:decentraland:amoy:collections-v2:${COLLECTION.toLowerCase()}:8`;
    const imported = parseOutfitImport(link)!.items;
    expect(imported).toEqual([shirtRef, { ...shirtRef, itemId: "8" }]);
    expect(resolveOutfitItem(imported[0]!, [hat])).toBeNull();
    // Saved and read back, it keeps the network.
    expect(parseOutfit({ id: "o", name: "Look", items: imported })?.items).toEqual(imported);
  });
});
