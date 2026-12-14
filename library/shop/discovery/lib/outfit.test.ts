// from: shop@94584a5c:app/src/lib/outfit.spec.ts
import { describe, it, expect } from "vitest"
import {
  isWearable,
  slotOf,
  defaultWorn,
  toggleWorn,
  conflictingIds,
  wornKey,
  wornUrns,
  outfitPreviewUrns,
  playingEmote
} from "./outfit"
import type { CatalogItem } from "./catalogItem"

function item(over: Partial<CatalogItem> & { id: string }): CatalogItem {
  return {
    name: over.id,
    creator: "",
    contractAddress: "0xc",
    itemId: "1",
    category: "wearable",
    rarity: "common",
    network: "MATIC",
    chainId: 80002,
    thumbnail: "",
    priceCredits: 1,
    gender: null,
    isSmart: false,
    ...over
  }
}

const hatA = item({ id: "a", wearableCategory: "hat", itemId: "10" })
const hatB = item({ id: "b", wearableCategory: "hat", itemId: "11" })
const top = item({ id: "c", wearableCategory: "upper_body", itemId: "12" })
const danceEmote = item({ id: "e", category: "emote", wearableCategory: "dance", itemId: "13" })

describe("isWearable", () => {
  it("is true for wearables and false for emotes", () => {
    expect(isWearable(hatA)).toBe(true)
    expect(isWearable(danceEmote)).toBe(false)
  })
})

describe("slotOf", () => {
  it("uses the wearable sub-category", () => {
    expect(slotOf(hatA)).toBe("hat")
    expect(slotOf(top)).toBe("upper_body")
  })
  it("falls back to a per-item slot when the category is unknown", () => {
    expect(slotOf(item({ id: "x", wearableCategory: undefined }))).toBe("unknown:x")
  })
  it("is null for an emote", () => {
    expect(slotOf(danceEmote)).toBeNull()
  })
})

// The worn set holds each item's wornKey: its chain and catalogue ID. These items are all on Amoy.
const keys = (...ids: string[]): string[] => ids.map((id) => `80002:${id}`)

describe("defaultWorn", () => {
  it("equips one wearable per slot (first wins) and skips emotes", () => {
    const worn = defaultWorn([hatA, hatB, top, danceEmote])
    expect([...worn].sort()).toEqual(keys("a", "c")) // hatB dropped (slot taken), emote excluded
  })
})

describe("toggleWorn", () => {
  const all = [hatA, hatB, top]

  it("equips an item into a free slot", () => {
    const worn = toggleWorn(new Set(keys("a")), top, all)
    expect([...worn].sort()).toEqual(keys("a", "c"))
  })

  it("swaps out the item already in the same slot", () => {
    const worn = toggleWorn(new Set(keys("a", "c")), hatB, all)
    expect([...worn].sort()).toEqual(keys("b", "c")) // hatA swapped out for hatB
  })

  it("unequips an already-worn item", () => {
    const worn = toggleWorn(new Set(keys("a", "c")), hatA, all)
    expect([...worn].sort()).toEqual(keys("c"))
  })

  it("is a no-op for an emote", () => {
    const before = new Set(keys("a"))
    const after = toggleWorn(before, danceEmote, [...all, danceEmote])
    expect([...after]).toEqual(keys("a"))
  })
})

describe("conflictingIds", () => {
  it("flags every item sharing a slot with another", () => {
    expect([...conflictingIds([hatA, hatB, top])].sort()).toEqual(keys("a", "b"))
  })
  it("flags nothing when all slots are distinct", () => {
    expect(conflictingIds([hatA, top]).size).toBe(0)
  })
  it("ignores emotes", () => {
    expect(conflictingIds([top, danceEmote]).size).toBe(0)
  })
})

describe("wornUrns", () => {
  it("returns URNs for equipped wearables in cart order, skipping emotes", () => {
    const urns = wornUrns([hatA, top, danceEmote], new Set(keys("a", "c", "e")))
    expect(urns).toEqual(["urn:decentraland:amoy:collections-v2:0xc:10", "urn:decentraland:amoy:collections-v2:0xc:12"])
  })
  it("skips items that are not equipped", () => {
    expect(wornUrns([hatA, top], new Set(keys("a")))).toEqual(["urn:decentraland:amoy:collections-v2:0xc:10"])
  })
  it("skips wearables with no itemId (no equippable URN)", () => {
    const noItem = item({ id: "n", wearableCategory: "hat", itemId: null })
    expect(wornUrns([noItem], new Set(keys("n")))).toEqual([])
  })
})

describe("outfitPreviewUrns", () => {
  const urn = (itemId: string) => `urn:decentraland:amoy:collections-v2:0xc:${itemId}`

  it("keeps the wearables in authored order when there is no emote", () => {
    expect(outfitPreviewUrns([hatA, top])).toEqual([urn("10"), urn("12")])
  })

  // Position, not membership: Unity's marketplace mode reads urns[0] and ignores the rest.
  it("puts the emote FIRST, ahead of every wearable", () => {
    expect(outfitPreviewUrns([hatA, top, danceEmote])).toEqual([urn("13"), urn("10"), urn("12")])
  })

  it("sends only the first emote, so both renderers play the same one", () => {
    const second = item({ id: "e2", category: "emote", wearableCategory: "fun", itemId: "14" })
    expect(outfitPreviewUrns([danceEmote, hatA, second])).toEqual([urn("13"), urn("10")])
  })

  it("skips items with no itemId", () => {
    const noItem = item({ id: "n", wearableCategory: "hat", itemId: null })
    expect(outfitPreviewUrns([noItem, top])).toEqual([urn("12")])
  })
})

describe("playingEmote", () => {
  it("is the first emote in authored order, or nothing", () => {
    const second = item({ id: "e2", category: "emote", itemId: "14" })
    expect(playingEmote([hatA, danceEmote, second])?.id).toBe("e")
    expect(playingEmote([hatA, top])).toBeUndefined()
  })
})

describe("the two networks' items at one address and ID", () => {
  // Same catalogue ID, two chains: the Ethereum item has its own URN; the Polygon one's is synthesized.
  const ETHEREUM_URN = "urn:decentraland:ethereum:collections-v1:twins:blue_hat"
  const ethHat = item({ id: "0xc-7", itemId: "7", wearableCategory: "hat", chainId: 1, network: "ETHEREUM", urn: ETHEREUM_URN })
  const polyHat = item({ id: "0xc-7", itemId: "7", wearableCategory: "hat", chainId: 137, network: "MATIC" })
  const POLYGON_URN = "urn:decentraland:matic:collections-v2:0xc:7"
  const look = (items: CatalogItem[]) => wornUrns(items, defaultWorn(items))

  it("in one slot, wears only the first, in either order", () => {
    expect(look([ethHat, polyHat])).toEqual([ETHEREUM_URN])
    expect(look([polyHat, ethHat])).toEqual([POLYGON_URN])
    expect(conflictingIds([ethHat, polyHat])).toEqual(new Set([wornKey(ethHat), wornKey(polyHat)]))
  })

  it("in two slots, wears both", () => {
    const polyTop = { ...polyHat, wearableCategory: "upper_body" }
    expect(look([ethHat, polyTop])).toEqual([ETHEREUM_URN, POLYGON_URN])
  })

  it("swaps one for the other in the fitting room, and takes off only the one worn", () => {
    const all = [ethHat, polyHat]
    const withEth = new Set([wornKey(ethHat)])
    expect([...toggleWorn(withEth, polyHat, all)]).toEqual([wornKey(polyHat)])
    expect([...toggleWorn(withEth, ethHat, all)]).toEqual([])
  })

  it("leaves out an Ethereum item without a URN rather than draw the Polygon item in its place", () => {
    const { urn: _, ...bare } = ethHat
    expect(look([bare as CatalogItem])).toEqual([])
    expect(outfitPreviewUrns([bare as CatalogItem])).toEqual([])
    // Polygon and Amoy items still get theirs.
    expect(look([polyHat])).toEqual([POLYGON_URN])
    expect(look([hatA])).toEqual(["urn:decentraland:amoy:collections-v2:0xc:10"])
  })
})
