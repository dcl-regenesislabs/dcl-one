// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { stashResumeIntent, takeResumeIntent } from "./shop-auth-return";

const key = "shop:resume_after_signin";
afterEach(() => sessionStorage.clear());

describe("an existing sign-in return intent", () => {
  it("resumes a safe item path once at the fifteen-minute boundary", () => {
    sessionStorage.setItem(key, '{"type":"item-buy","path":"/shop/item/abc/1","at":1000}');
    expect(takeResumeIntent("item-buy", 901_000)).toEqual({ type: "item-buy", path: "/shop/item/abc/1" });
    expect(takeResumeIntent("item-buy", 901_000)).toBeNull();
  });

  it("discards an expired checkout or unsafe item path", () => {
    sessionStorage.setItem(key, '{"type":"cart-checkout","at":1000}');
    expect(takeResumeIntent("cart-checkout", 901_001)).toBeNull();
    sessionStorage.setItem(key, '{"type":"item-buy","path":"//external.example","at":1000}');
    expect(takeResumeIntent("item-buy", 1000)).toBeNull();
  });

  describe("when a stored path starts with a slash and backslash", () => {
    it("should discard the intent", () => {
      stashResumeIntent({ type: "item-buy", path: "/\\external.example" }, 1000);
      expect(takeResumeIntent("item-buy", 1000)).toBeNull();
    });
  });
});
