import { describe, expect, it } from "vitest";
import { LAND_NETWORKS, landTokenId } from "@shop/land/contracts";
import { CHAIN } from "@shop/model/chain";
import { resolveShopAlias } from "@shop/route-aliases";
import { shopPath } from "@shop/route-pages";

const { land: LAND_CONTRACT, estate: ESTATE_CONTRACT } = LAND_NETWORKS[CHAIN.ETHEREUM]!;
const ALIAS_PLAN: readonly string[] = [
  "/shop -> /shop/overview",
  "/shop/market -> /shop/items",
  "/shop/my-purchases -> /shop/activity",
  "/shop/assets -> /shop/items",
  "/shop/assets/* -> /shop/items/*",
  "/shop/my-assets -> /shop/my-items",
  "/shop/import -> /shop/activity?section=listings",
  "/shop/authorizations -> /shop/settings",
  "/shop/parcels/:x/:y -> /shop/token/<LAND>/<tokenId>",
  "/shop/estates/:estateId -> /shop/token/<EstateRegistry>/:estateId",
  "/shop/items (query kept)",
];

describe("the Shop URL plan", () => {
  it("every alias and resolver the plan assigns to routes.tsx resolves as it says", () => {
    expect(ALIAS_PLAN).toHaveLength(11);
    const expectations: [string, string][] = [
      ["/shop", "/shop/overview"],
      ["/shop/market", "/shop/items"],
      ["/shop/my-purchases", "/shop/activity"],
      ["/shop/assets", "/shop/items"],
      ["/shop/assets/creator/0xabc", "/shop/items/creator/0xabc"],
      ["/shop/my-assets", "/shop/my-items"],
      ["/shop/import", "/shop/activity?section=listings"],
      ["/shop/authorizations", "/shop/settings"],
      ["/shop/parcels/12/-4", `/shop/token/${LAND_CONTRACT}/${landTokenId(12, -4)}`],
      ["/shop/estates/55", `/shop/token/${ESTATE_CONTRACT}/55`],
      ["/shop/browse?assetType=nft", "/shop/items?assetType=nft"],
    ];
    for (const [from, to] of expectations) {
      const [path, search = ""] = from.split("?");
      expect(resolveShopAlias(path!, search ? `?${search}` : ""), from).toBe(to);
    }
    for (const alias of ALIAS_PLAN) {
      const [from] = alias.split(" -> ");
      const concrete = from!.replace("/*", "/x").replace(" (query kept)", "");
      if (concrete === "/shop/items") continue;
      expect(resolveShopAlias(concrete.replace(":x/:y", "1/2").replace(":estateId", "3")), alias).not.toBeNull();
    }
  });
});

describe("aliases keep asset identity, the query and the return destination", () => {
  it("merges the query like upstream AliasRedirect, carries the rest of a renamed path", () => {
    expect(resolveShopAlias("/shop/", "?x=1", "#top")).toBe("/shop/overview?x=1#top");
    expect(resolveShopAlias("/shop/import", "?x=1&section=feed")).toBe("/shop/activity?x=1&section=listings");
    expect(resolveShopAlias("/shop/assets/outfits/9", "?returnTo=%2Fshop%2Fcart")).toBe("/shop/items/outfits/9?returnTo=%2Fshop%2Fcart");
    expect(resolveShopAlias("/shop/parcels/1/2/detail", "?returnTo=%2Fshop")).toBe(`/shop/token/${LAND_CONTRACT}/${landTokenId(1, 2)}?returnTo=%2Fshop`);
    expect(resolveShopAlias("/shop/browse", "?section=land")).toBe("/shop/lands");
    expect(resolveShopAlias("/shop/browse", "?section=ens")).toBe("/shop/names");
  });

  it("pages and foreign paths are not aliases", () => {
    expect(resolveShopAlias("/shop/overview")).toBeNull();
    expect(resolveShopAlias("/shop/token/0xabc/1")).toBeNull();
    expect(resolveShopAlias("/marketplace/browse")).toBeNull();
    expect(resolveShopAlias("/shopping")).toBeNull();
    expect(resolveShopAlias("/shop/estates/nope")).toBeNull();
  });

  it.each(["/shop/estates/%E0", "/shop/parcels/%E0/2", "/shop/parcels/1/%"])(
    "should treat the malformed escape in %s as no alias instead of throwing",
    (pathname) => {
      expect(resolveShopAlias(pathname)).toBeNull();
    },
  );

  it("should name the given network's registries for a parcel and an estate", () => {
    const contracts = { land: "0x" + "a".repeat(40), estate: "0x" + "b".repeat(40) };

    expect(resolveShopAlias("/shop/parcels/1/2", "", "", { contracts })).toBe(`/shop/token/${contracts.land}/${landTokenId(1, 2)}`);
    expect(resolveShopAlias("/shop/estates/7", "", "", { contracts })).toBe(`/shop/token/${contracts.estate}/7`);
  });

  it("builds canonical links", () => {
    expect(shopPath("itemDetail", { contractAddress: "0xabc", itemId: 7 })).toBe("/shop/item/0xabc/7");
    expect(shopPath("tokenBuyStatus", { contractAddress: "0xabc", tokenId: "42" })).toBe("/shop/token/0xabc/42/buy/status");
    expect(() => shopPath("tokenSell", { contractAddress: "0xabc" })).toThrow();
  });
});
