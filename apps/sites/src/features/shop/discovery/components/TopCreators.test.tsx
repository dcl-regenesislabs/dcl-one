// @vitest-environment jsdom
import "../../test-setup";
// The top creators' names: taken from the ranking when it carries their profiles, and asked of
// /shop-api/v1/profiles/faces only for the creators it does not.

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { setShopClient } from "@shop/api/document-client";
import { catalogClient } from "../fixtures";
import { invalidateShopQueries } from "@shop/discovery/queryCache";
import { loadTopCreators } from "./TopCreators";

const CARRIED = "0x00000000000000000000000000000000000000aa";
const MISSING = "0x00000000000000000000000000000000000000bb";

const asked: string[][] = [];
beforeEach(() => {
  asked.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input instanceof Request ? input.url : input);
      if (!url.includes("/shop-api/v1/profiles/faces")) return new Response("{}", { status: 200 });
      const ids = (JSON.parse(String(init?.body ?? "{}")) as { ids?: string[] }).ids ?? [];
      asked.push(ids);
      const avatars = ids.map((id) => ({ avatars: [{ ethAddress: id, userId: id, name: "Asked", hasClaimedName: true, avatar: {} }] }));
      return new Response(JSON.stringify(avatars), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  invalidateShopQueries();
});
afterEach(() => {
  setShopClient(null);
  vi.unstubAllGlobals();
});

describe("loadTopCreators", () => {
  it("asks /shop-api/v1/profiles/faces only for the creators the ranking carries no profile for", async () => {
    const ranked = (id: string, extra: object = {}) => ({ id, sales: 9, totalSales: 9, collections: 1, items: 3, ...extra });
    setShopClient(
      catalogClient("ok", {
        "/v3/catalog/creators": { data: [ranked(CARRIED, { profile: { name: "Carried", face: null, claimed: true } }), ranked(MISSING)] },
      }),
    );
    const creators = await loadTopCreators();
    expect(asked.flat()).toEqual([MISSING]);
    const named = Object.fromEntries(creators.map((c) => [c.address.toLowerCase(), c.name]));
    expect(named[CARRIED]).toBe("Carried");
    expect(named[MISSING]).toBe("Asked");
  });

  // The rail shows only creators with a claimed NAME, so the unread one sits out; the carried one stays.
  it("keeps the rail when the creators' profiles can't be read", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 500 })));
    const ranked = (id: string, extra: object = {}) => ({ id, sales: 9, totalSales: 9, collections: 1, items: 3, ...extra });
    setShopClient(
      catalogClient("ok", {
        "/v3/catalog/creators": { data: [ranked(CARRIED, { profile: { name: "Carried", face: null, claimed: true } }), ranked(MISSING)] },
      }),
    );
    const creators = await loadTopCreators();
    const named = Object.fromEntries(creators.map((c) => [c.address.toLowerCase(), c.name]));
    expect(named).toEqual({ [CARRIED]: "Carried" });
  });
});
