import { describe, expect, it } from "vitest";

import { SHOP_ROUTES, shopPath } from "./route-pages";

describe("the canonical Shop routes", () => {
  it("assigns one path and one ID per page", () => {
    expect(new Set(SHOP_ROUTES.map(({ id }) => id)).size).toBe(SHOP_ROUTES.length);
    expect(new Set(SHOP_ROUTES.map(({ path }) => path)).size).toBe(SHOP_ROUTES.length);
  });

  it("encodes reserved characters in path parameters", () => {
    expect(shopPath("favoriteList", { listId: "QA /?" })).toBe("/shop/my-favorites/QA%20%2F%3F");
  });

  it("names the missing parameter for an incomplete link", () => {
    expect(() => shopPath("tokenSell", { contractAddress: "0xabc" })).toThrow("missing :tokenId for tokenSell");
  });
});
