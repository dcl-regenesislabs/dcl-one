// @vitest-environment jsdom
import "../../test-setup";
// from: shop@94584a5c:app/src/lib/wearable-rules.spec.ts
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest"


import { fetchEntities } from "../../../wearable-preview/outfit"
import { keepEquipped, faceOnly, hiddenBy, type WearableRule } from "@shop/detail/lib/wearableRules";
import { fetchItemHides, fetchWearableRules, fetchVrmExportBlocked, sharedEntityBase } from "./wearable-rules";

// Categories stay plain strings at the call sites (they read as the Catalyst writes them); the cast is
// the same trust the wire type takes.
function rule(urn: string, category: string, hides: string[] = [], replaces: string[] = []): WearableRule {
  return { urn, category: category as WearableRule["category"], hides, replaces }
}

// Entities stay cached for the page's life (the preview shares the cache), so each test reads from its own peer.
let peers = 0
let peer = ""
beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn())
  peer = `https://peer-${++peers}.test`
  ;(window as unknown as { __CATALYST_BASE__?: string }).__CATALYST_BASE__ = peer
})
afterEach(() => {
  vi.unstubAllGlobals()
  delete (window as unknown as { __CATALYST_BASE__?: string }).__CATALYST_BASE__
})

describe("what an equipped wearable hides", () => {
  it("should be what it declares, from either field", () => {
    expect([...hiddenBy(rule("a", "upper_body", ["hands"], ["hands_wear"]))]).toEqual(["hands", "hands_wear"])
  })

  /**
   * The case the fitting room was failing on. A real skin declares the accessory slots it hides (hat, mask,
   * eyewear…) and says nothing about the body it plainly covers, so reading `hides` alone left it sitting on
   * top of every body wearable.
   */
  it("should include the whole body for a skin, declared or not", () => {
    const skin = rule("s", "skin", ["hat", "mask"])
    const hidden = hiddenBy(skin)
    expect(hidden.has("hat")).toBe(true)
    for (const body of ["upper_body", "lower_body", "feet", "hair"]) expect(hidden.has(body)).toBe(true)
  })
})

describe("when deciding which of the avatar’s wearables stay on", () => {
  it("should drop the skin that would hide the item being tried on", () => {
    const equipped = [rule("skin-urn", "skin", ["hat"]), rule("brows", "eyebrows"), rule("shoes", "feet")]

    // Trying on a hat: the skin hides hats, so it goes. Eyebrows are untouched…
    expect(keepEquipped(equipped, ["hat"])).toEqual(["brows", "shoes"])
  })

  it("should drop an equipped wearable of the same category — that is a swap, not a conflict", () => {
    const equipped = [rule("their-hat", "hat"), rule("their-shirt", "upper_body")]
    expect(keepEquipped(equipped, ["hat"])).toEqual(["their-shirt"])
  })

  it("should keep everything when nothing is in the way", () => {
    const equipped = [rule("brows", "eyebrows"), rule("shoes", "feet")]
    expect(keepEquipped(equipped, ["hat"])).toEqual(["brows", "shoes"])
  })

  it("should keep everything when nothing is being tried on", () => {
    const equipped = [rule("skin-urn", "skin"), rule("brows", "eyebrows")]
    expect(keepEquipped(equipped, [])).toEqual(["skin-urn", "brows"])
  })

  it("should preserve the avatar’s own order", () => {
    const equipped = [rule("a", "eyebrows"), rule("b", "mouth"), rule("c", "feet")]
    expect(keepEquipped(equipped, ["hat"])).toEqual(["a", "b", "c"])
  })
})

describe("when deciding what an outfit preview borrows from the avatar", () => {
  it("should keep the face and drop everything else", () => {
    const equipped = [
      rule("their-hat", "hat"),
      rule("their-eyes", "eyes"),
      rule("their-hair", "hair"),
      rule("their-brows", "eyebrows"),
      rule("their-shoes", "feet"),
      rule("their-mouth", "mouth"),
      rule("their-shirt", "upper_body")
    ]

    expect(faceOnly(equipped)).toEqual(["their-eyes", "their-brows", "their-mouth"])
  })

  /** The hair COLOUR is kept (it travels with the other colours) — the hairstyle is a wearable, so it goes. */
  it("should not treat hair or facial hair as part of the face", () => {
    expect(faceOnly([rule("h", "hair"), rule("b", "facial_hair")])).toEqual([])
  })

  it("should preserve the avatar’s own order", () => {
    expect(faceOnly([rule("m", "mouth"), rule("e", "eyes")])).toEqual(["m", "e"])
  })

  it("should answer with nothing when the Catalyst told us nothing", () => {
    expect(faceOnly([])).toEqual([])
  })
})

describe("when reading the rules from the Catalyst", () => {
  it("should ask for every urn at once and answer in that order", async () => {
    vi.mocked(fetch).mockResolvedValue({
      ok: true,
      json: async () => [
        { pointers: ["urn:b"], metadata: { data: { category: "feet", hides: [] } } },
        { pointers: ["urn:a"], metadata: { data: { category: "skin", hides: ["hat"], replaces: ["head"] } } }
      ]
    } as Response)

    const rules = await fetchWearableRules(["urn:a", "urn:b"])

    expect(rules.map(r => r.urn)).toEqual(["urn:a", "urn:b"])
    expect(rules[0]).toEqual({ urn: "urn:a", category: "skin", hides: ["hat"], replaces: ["head"] })
    const [url, init] = vi.mocked(fetch).mock.calls[0]!
    expect(url).toBe(`${peer}/content/entities/active`)
    const body = (init as RequestInit).body
    expect(JSON.parse(typeof body === "string" ? body : "")).toEqual({ pointers: ["urn:a", "urn:b"] })
    expect(vi.mocked(fetch)).toHaveBeenCalledTimes(1)
  })

  it("should read only the slot names of a malformed entity's lists", async () => {
    vi.mocked(fetch).mockResolvedValue({
      ok: true,
      json: async () => [{ pointers: ["urn:a"], metadata: { data: { category: "hat", hides: [null, "hair", 7], replaces: { head: true } } } }]
    } as Response)

    expect(await fetchWearableRules(["urn:a"])).toEqual([{ urn: "urn:a", category: "hat", hides: ["hair"], replaces: [] }])
  })

  it("should skip an urn the Catalyst does not know rather than invent a rule for it", async () => {
    vi.mocked(fetch).mockResolvedValue({
      ok: true,
      json: async () => [{ pointers: ["urn:a"], metadata: { data: { category: "hat" } } }]
    } as Response)

    expect((await fetchWearableRules(["urn:a", "urn:missing"])).map(r => r.urn)).toEqual(["urn:a"])
  })

  /**
   * Dressing the avatar must not depend on this call. An empty list is the "know nothing" answer, and every
   * caller then leaves the avatar exactly as it was.
   */
  it("should answer with nothing — never throw — when the Catalyst fails", async () => {
    vi.mocked(fetch).mockRejectedValue(new Error("offline"))
    expect(await fetchWearableRules(["urn:a"])).toEqual([])

    vi.mocked(fetch).mockResolvedValue({ ok: false, status: 500, json: async () => [] } as Response)
    expect(await fetchWearableRules(["urn:a"])).toEqual([])
  })

  it("should not call out at all for an empty list", async () => {
    expect(await fetchWearableRules([])).toEqual([])
    expect(vi.mocked(fetch)).not.toHaveBeenCalled()
  })

  it("should read the body and the item in the same request and leave them cached for the preview", async () => {
    vi.mocked(fetch).mockResolvedValue({
      ok: true,
      json: async () => [
        { pointers: ["urn:a"], metadata: { data: { category: "hat" } } },
        { pointers: ["urn:body"], metadata: { data: { category: "body_shape" } } },
        { pointers: ["urn:item"], metadata: { data: { category: "upper_body" } } }
      ]
    } as Response)

    expect((await fetchWearableRules(["urn:a"], ["urn:body", "urn:item"])).map(r => r.urn)).toEqual(["urn:a"])
    const body = (vi.mocked(fetch).mock.calls[0]![1] as RequestInit).body
    expect(JSON.parse(typeof body === "string" ? body : "")).toEqual({ pointers: ["urn:a", "urn:body", "urn:item"] })

    const cached = await fetchEntities(peer, ["urn:a", "urn:body", "urn:item"])
    expect([...cached.keys()]).toEqual(["urn:a", "urn:body", "urn:item"])
    expect(vi.mocked(fetch)).toHaveBeenCalledTimes(1)
  })

  it("should still read the body and the item when nothing is worn", async () => {
    vi.mocked(fetch).mockResolvedValue({ ok: true, json: async () => [] } as Response)
    expect(await fetchWearableRules([], ["urn:body"])).toEqual([])
    expect(vi.mocked(fetch)).toHaveBeenCalledTimes(1)
  })
})

// `blockVrmExport` exists on the entity and on no marketplace endpoint, which is why it has its own read.
describe("when asking whether VRM export is blocked", () => {
  const entity = (blockVrmExport?: boolean) =>
    ({
      ok: true,
      json: async () => [{ pointers: ["urn:a"], metadata: { data: { category: "hat", blockVrmExport } } }]
    }) as Response

  it("should report the flag the creator set", async () => {
    vi.mocked(fetch).mockResolvedValue(entity(true))
    expect(await fetchVrmExportBlocked("urn:a")).toBe(true)
  })

  it("should report false when the flag is absent — most wearables allow it", async () => {
    vi.mocked(fetch).mockResolvedValue(entity(undefined))
    expect(await fetchVrmExportBlocked("urn:a")).toBe(false)
  })

  /**
   * Null, not false: "we could not find out" and "export is allowed" are different answers, and the page shows
   * the badge on neither — but only the first should ever be retried or reasoned about as unknown.
   */
  it("should answer null when the item or the Catalyst cannot be read", async () => {
    vi.mocked(fetch).mockResolvedValue({ ok: true, json: async () => [] } as Response)
    expect(await fetchVrmExportBlocked("urn:a")).toBeNull()

    vi.mocked(fetch).mockRejectedValue(new Error("offline"))
    expect(await fetchVrmExportBlocked("urn:b")).toBeNull()
  })

  it("should leave the item cached, so the preview's read of it makes no request", async () => {
    vi.mocked(fetch).mockResolvedValue(entity(false))
    expect(await fetchVrmExportBlocked("urn:a")).toBe(false)
    expect(await fetchWearableRules([], ["urn:a"])).toEqual([])
    expect(vi.mocked(fetch)).toHaveBeenCalledTimes(1)
  })
})

describe("when asking what the item hides", () => {
  const entity = (data: Record<string, unknown>) =>
    ({ ok: true, json: async () => [{ pointers: ["urn:a"], metadata: { data } }] }) as Response

  it("should list what it hides and replaces, in that order, without its own slot", async () => {
    vi.mocked(fetch).mockResolvedValue(entity({ category: "mask", hides: ["eyebrows", "mask", "eyewear"], replaces: ["tiara"] }))
    expect(await fetchItemHides("urn:a")).toEqual(["eyebrows", "eyewear", "tiara"])
  })

  it("should list the whole body for a skin", async () => {
    vi.mocked(fetch).mockResolvedValue(entity({ category: "skin", hides: ["hat"] }))
    const hides = await fetchItemHides("urn:a")
    expect(hides?.[0]).toBe("hat")
    expect(hides).toEqual(expect.arrayContaining(["upper_body", "lower_body", "feet", "hair"]))
    expect(hides).not.toContain("skin")
  })

  it("should answer an empty list for a wearable that hides nothing", async () => {
    vi.mocked(fetch).mockResolvedValue(entity({ category: "hat" }))
    expect(await fetchItemHides("urn:a")).toEqual([])
  })

  it("should keep only the slot names of a malformed entity's lists", async () => {
    vi.mocked(fetch).mockResolvedValue(entity({ category: "hat", hides: ["hair", 3, null, {}, "eyewear"], replaces: "tiara" }))
    expect(await fetchItemHides("urn:a")).toEqual(["hair", "eyewear"])
  })

  it("should answer null when the item or the Catalyst cannot be read", async () => {
    vi.mocked(fetch).mockResolvedValue({ ok: true, json: async () => [] } as Response)
    expect(await fetchItemHides("urn:a")).toBeNull()
    vi.mocked(fetch).mockRejectedValue(new Error("offline"))
    expect(await fetchItemHides("urn:b")).toBeNull()
  })

  it("should share the entity the VRM flag read, with no request of its own", async () => {
    vi.mocked(fetch).mockResolvedValue(entity({ category: "mask", hides: ["eyewear"] }))
    expect(await fetchVrmExportBlocked("urn:a")).toBe(false)
    expect(await fetchItemHides("urn:a")).toEqual(["eyewear"])
    expect(vi.mocked(fetch)).toHaveBeenCalledTimes(1)
  })
})

describe("the one Catalyst an outfit's entities share", () => {
  const AMOY_PEER = "https://peer.amoy.test"
  const AMOY = "urn:decentraland:amoy:collections-v2:0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:1"
  const MATIC = "urn:decentraland:matic:collections-v2:0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb:2"
  const BODY = "urn:decentraland:off-chain:base-avatars:BaseMale"
  const V1 = "urn:decentraland:ethereum:collections-v1:halloween_2019:pumpkin_mask"
  const peered = window as unknown as { __SHOP_PEERS__?: Record<string, string> }
  afterEach(() => {
    delete peered.__SHOP_PEERS__
  })

  it("should be the item's network's peer, whatever the off-chain body would fall back to", () => {
    peered.__SHOP_PEERS__ = { amoy: AMOY_PEER }
    expect(sharedEntityBase([AMOY, BODY])).toBe(AMOY_PEER)
  })

  it("should be none when a collections-v1 wearable joins an Amoy item: the Amoy peer may not serve it", () => {
    peered.__SHOP_PEERS__ = { amoy: AMOY_PEER }
    expect(sharedEntityBase([AMOY, BODY, V1])).toBeUndefined()
  })

  it("should be none when the outfit's networks have different peers", () => {
    peered.__SHOP_PEERS__ = { amoy: AMOY_PEER }
    expect(sharedEntityBase([AMOY, BODY, MATIC])).toBeUndefined()
  })

  it("should be the host's base for an outfit of URNs with no network, and for any outfit when no network has its own peer", () => {
    expect(sharedEntityBase([BODY, V1])).toBe(peer)
    expect(sharedEntityBase([AMOY, BODY, MATIC])).toBe(peer)
  })
})
