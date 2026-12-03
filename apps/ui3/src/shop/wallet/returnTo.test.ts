import { afterEach, describe, expect, it } from "vitest";
import { stashWalletReturn, takeWalletReturn } from "./returnTo";

const KEY = "dcl-shop-wallet-return:v1";
const entry = { itemName: "Hat", itemHref: "/shop/items/0xabc/1", returnTo: "/shop/cart", fromAccount: null };

afterEach(() => sessionStorage.clear());

describe("wallet return destination", () => {
  it("keeps a same-origin path through a stash and a take", () => {
    stashWalletReturn(entry, 1000);
    expect(takeWalletReturn(2000)).toMatchObject({ returnTo: "/shop/cart", itemHref: "/shop/items/0xabc/1" });
    expect(sessionStorage.getItem(KEY)).toBeNull();
  });

  it.each(["//evil.example", "/\\evil.example", "/\t/evil.example", "/\n/evil.example", "/shop\r/x", "https://evil.example", ""])(
    "refuses to stash %j as a destination",
    (path) => {
      stashWalletReturn({ ...entry, returnTo: path }, 1000);
      stashWalletReturn({ ...entry, itemHref: path }, 1000);
      expect(sessionStorage.getItem(KEY)).toBeNull();
    },
  );

  it("drops a stored entry whose destination leaves the origin", () => {
    sessionStorage.setItem(KEY, JSON.stringify({ ...entry, returnTo: "/\t/evil.example", at: 1000 }));
    expect(takeWalletReturn(2000)).toBeNull();
    expect(sessionStorage.getItem(KEY)).toBeNull();
  });

  it("drops a stored entry whose destination is not a string", () => {
    sessionStorage.setItem(KEY, JSON.stringify({ ...entry, returnTo: 42, at: 1000 }));
    expect(takeWalletReturn(2000)).toBeNull();
  });
});
