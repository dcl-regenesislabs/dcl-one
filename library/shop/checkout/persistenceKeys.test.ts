import { describe, expect, it } from "vitest";
import { createCartStore } from "../cart/store";
import { exactGrantLock, pendingGrantKey, RESUME_CART_KEY, splitHoldKey, splitHoldLockName } from "./persistenceKeys";
import { parseSplitHold, splitHoldKeeps, SPLIT_HOLD_MS } from "./purchase/splitRecord";

describe("Shop data written before the migration", () => {
  it("restores the cart and checkout through their original account keys", () => {
    const account = "0x00000000000000000000000000000000000000aa";
    const asset = { chainId: 137, contract: account, token: { kind: "item", itemId: "7" } };
    const checkout = { id: "started", account, groups: [], createdAt: 20 };
    const values = new Map([
      [`dcl-shop-cart:v1:${account}`, JSON.stringify({ version: 1, lines: [{ id: "stored-line", display: { name: "Hat" }, asset, method: "mana", quantity: 2 }] })],
      [`dcl-shop-checkout:v1:${account}`, JSON.stringify(checkout)],
    ]);
    const store = createCartStore({ storage: () => ({
      getItem: (key) => values.get(key) ?? null,
      setItem: (key, value) => { values.set(key, value); },
      removeItem: (key) => { values.delete(key); },
    }) });
    store.scopeTo(account.toUpperCase());
    expect(store.getSnapshot().checkout).toEqual(checkout);
    expect(store.getSnapshot().lines).toMatchObject([{ id: "stored-line", quantity: 2, method: "mana" }]);
  });

  it("retains the same grant and split storage keys and cross-window lock names", () => {
    const target = { chainId: 137, contractAddress: "0xABC", spenderAddress: "0xDEF" };
    expect(pendingGrantKey(target, "0xAAA")).toBe("dcl-shop-exact-grant:v2:0xaaa:137:0xabc:0xdef");
    expect(exactGrantLock(target, "0xAAA")).toBe("dcl-shop-exact-grant:0xaaa:137:0xabc:0xdef");
    expect(splitHoldKey("0xAAA", "item:7")).toBe("dcl-shop-buynow-split:v1:0xaaa:item:7");
    expect(splitHoldLockName("0xAAA", "item:7")).toBe("dcl-shop-buynow-split:0xaaa:item:7");
    expect(splitHoldKey(null, "item:7")).toBe("dcl-shop-buynow-split:v1:anonymous:item:7");
    expect(RESUME_CART_KEY).toBe("dcl_shop_resume_cart");
  });

  it("expires a legacy timestamp at the established deadline and retains a recorded credit", () => {
    const timestamp = parseSplitHold("123")!;
    expect(splitHoldKeeps(timestamp, 123 + SPLIT_HOLD_MS - 1)).toBe(true);
    expect(splitHoldKeeps(timestamp, 123 + SPLIT_HOLD_MS)).toBe(false);
    const held = parseSplitHold('{"at":123,"attempt":"old","creditId":"accepted","creditExpiresAt":124}')!;
    expect(splitHoldKeeps(held, 123 + SPLIT_HOLD_MS)).toBe(true);
  });
});
