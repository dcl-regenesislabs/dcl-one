// @vitest-environment jsdom
import "../../test-setup";
import { describe, expect, it } from "vitest";

import type { NftResult } from "@catalyst-api/market/NftResult";
import { boundsParam, northWestOf, sceneViewHref, withOpenOrder } from "./LandBranch";
import { tradeManaPrice } from "./LandTradeBuy";
import type { Trade } from "../../market/lib/trades";

const OWNER = "0x6d8c33438a95b380914066e55fd3dc4bbfc7ddd6";
const ESTATE = "0x959e104e1a4db6317fa58f8295f586e1a978c297";
const NOW = 1_800_000_000_000;

const result = (order: NftResult["order"] = null) => ({ nft: { contractAddress: ESTATE, tokenId: "6178", owner: OWNER }, order, rental: null }) as unknown as NftResult;
const order = (over: Partial<NonNullable<NftResult["order"]>> = {}) =>
  ({
    id: "5ee4f0cc",
    marketplaceAddress: "0x1b67d0e31eeb6b52d8eeed71d3616c2f5b33b8e7",
    contractAddress: ESTATE,
    tokenId: "6178",
    owner: OWNER,
    buyer: "",
    price: "160000000000000000000000",
    status: "open",
    expiresAt: 1_842_382_800_000,
    createdAt: 1_773_155_908_588,
    updatedAt: 1_773_155_908_588,
    network: "ETHEREUM",
    chainId: 1,
    issuedId: "6178",
    tradeId: "5ee4f0cc",
    ...over,
  }) as NonNullable<NftResult["order"]>;

describe("withOpenOrder", () => {
  it("attaches the owner's open trade listing that /v1/nfts did not join", () => {
    expect(withOpenOrder(result(), [order()], NOW)?.order?.tradeId).toBe("5ee4f0cc");
  });

  it("keeps an order the NFT already carries", () => {
    const own = order({ id: "legacy", tradeId: null });
    expect(withOpenOrder(result(own), [order()], NOW)?.order?.id).toBe("legacy");
  });

  it("ignores a listing by a previous owner, an expired one, or another token's", () => {
    expect(withOpenOrder(result(), [order({ owner: "0x0000000000000000000000000000000000000001" })], NOW)?.order).toBeNull();
    expect(withOpenOrder(result(), [order({ expiresAt: NOW - 1 })], NOW)?.order).toBeNull();
    expect(withOpenOrder(result(), [order({ tokenId: "1" })], NOW)?.order).toBeNull();
  });
});

describe("tradeManaPrice", () => {
  it("reads the MANA leg of a LAND trade, and nothing from a trade without one", () => {
    const trade = { received: [{ assetType: 1, amount: "160000000000000000000000" }] } as unknown as Trade;
    expect(tradeManaPrice(trade)).toBe(160000000000000000000000n);
    expect(tradeManaPrice({ received: [] } as unknown as Trade)).toBeNull();
  });
});

describe("sceneViewHref", () => {
  it("frames the engine alone on the LAND's north-west parcel, walled in to all its parcels", () => {
    const href = sceneViewHref([{ x: -36, y: -108 }, { x: -37, y: -108 }])!;
    const url = new URL(href, "https://example.test");
    expect(url.pathname).toBe("/play/");
    expect(url.searchParams.get("hud")).toBe("0");
    expect(url.searchParams.get("position")).toBe("-37,-108");
    expect(url.searchParams.get("bounds")).toBe("-37,-108,-36,-108");
    // always a guest: the visitor's account never joins the scene's rooms from this frame, so a session they have
    // open elsewhere (another tab, the desktop client) is never ended by a second connection as them
    expect(url.searchParams.get("guest")).toBe("1");
    // the northernmost row first, as the coordinates and Jump In name it, whatever the parcels' order
    const estate = [{ x: 4, y: 1 }, { x: 5, y: 2 }, { x: 6, y: 2 }];
    expect(new URL(sceneViewHref(estate)!, "https://example.test").searchParams.get("position")).toBe("5,2");
    expect(northWestOf(estate)).toEqual({ x: 5, y: 2 });
    expect(northWestOf([])).toBeNull();
  });

  it("frames nothing without parcels", () => {
    expect(sceneViewHref([])).toBeNull();
  });

  const square = (x0: number, y0: number, w: number, h: number) =>
    Array.from({ length: w * h }, (_, i) => ({ x: x0 + (i % w), y: y0 + Math.floor(i / w) }));

  it("keeps the link short for the largest estate the Explorer walls in", () => {
    const href = sceneViewHref(square(-100, -60, 64, 64))!;
    expect(new URL(href, "https://example.test").searchParams.get("bounds")).toBe("-100,-60,-37,3");
    expect(href.length).toBeLessThan(120);
  });

  it("writes the parcels unencoded, so a scattered estate of a few hundred entries still fits", () => {
    // 400 parcels that touch only at corners: each its own entry. Encoded, `,` and `;` would take it past the budget.
    const stairs = Array.from({ length: 400 }, (_, i) => ({ x: i - 200, y: i - 200 }));
    const href = sceneViewHref(stairs)!;
    expect(href).not.toBeNull();
    expect(href).not.toMatch(/%2C|%3B/i);
    expect(encodeURIComponent(boundsParam(stairs)).length).toBeGreaterThan(4000);
    const url = new URL(href, "https://example.test");
    expect(url.searchParams.get("bounds")).toBe(boundsParam(stairs));
    expect(url.searchParams.get("position")).toBe("199,199");
    expect(url.searchParams.get("guest")).toBe("1");
  });

  it("offers no Scene View for a LAND the Explorer would not wall in, or whose link is too long", () => {
    // a parcel past the Explorer's 4096
    expect(sceneViewHref(square(0, 0, 64, 64).concat({ x: 64, y: 0 }))).toBeNull();
    // the same parcel twice is still one
    expect(sceneViewHref(square(0, 0, 64, 64).concat({ x: 0, y: 0 }))).not.toBeNull();
    // out of the Explorer's coordinate range
    expect(sceneViewHref([{ x: 32_767, y: 0 }])).toBeNull();
    expect(sceneViewHref([{ x: 0, y: -32_767 }])).toBeNull();
    expect(sceneViewHref([{ x: 32_766, y: -32_766 }])).not.toBeNull();
    // a scattered set: every parcel its own entry, past the link budget
    const scattered = Array.from({ length: 600 }, (_, i) => ({ x: (i % 30) * 2 - 100, y: Math.floor(i / 30) * 2 - 100 }));
    expect(sceneViewHref(scattered)).toBeNull();
  });
});

describe("boundsParam", () => {
  /** The parcels an entry list names, as the Explorer's parser reads it. */
  const expand = (param: string) =>
    new Set(
      param.split(";").flatMap((entry) => {
        const [x1, y1, x2 = x1, y2 = y1] = entry.split(",").map(Number) as [number, number, number?, number?];
        const out: string[] = [];
        for (let y = Math.min(y1, y2); y <= Math.max(y1, y2); y++) for (let x = Math.min(x1, x2!); x <= Math.max(x1, x2!); x++) out.push(`${x},${y}`);
        return out;
      }),
    );

  it("writes a lone parcel as a pair, a rectangle as its corners and other shapes as few rectangles", () => {
    expect(boundsParam([{ x: 5, y: -3 }])).toBe("5,-3");
    expect(boundsParam([{ x: 1, y: 1 }, { x: 0, y: 0 }, { x: 1, y: 0 }, { x: 0, y: 1 }])).toBe("0,0,1,1");
    // an L: the bottom row, and the column above its left end
    expect(boundsParam([{ x: 0, y: 0 }, { x: 1, y: 0 }, { x: 2, y: 0 }, { x: 0, y: 1 }, { x: 0, y: 2 }])).toBe("0,0,2,0;0,1,0,2");
  });

  it("names exactly the parcels it was given, whatever their shape and order", () => {
    const shapes = [
      [{ x: 0, y: 0 }, { x: 2, y: 0 }, { x: 0, y: 1 }, { x: 1, y: 1 }, { x: 2, y: 1 }, { x: 1, y: 3 }],
      [{ x: -1, y: 5 }, { x: -2, y: 5 }, { x: -1, y: 6 }, { x: -1, y: 4 }, { x: -3, y: 6 }],
      Array.from({ length: 40 }, (_, i) => ({ x: (i * 7) % 9, y: (i * 5) % 8 })),
    ];
    for (const parcels of shapes) {
      expect(expand(boundsParam(parcels))).toEqual(new Set(parcels.map((p) => `${p.x},${p.y}`)));
    }
  });
});
