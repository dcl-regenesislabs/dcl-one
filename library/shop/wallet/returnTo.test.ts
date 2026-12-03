import { describe, expect, it } from "vitest"
import type { CartStorage } from "../cart/store"
import { stashWalletReturn, takeWalletReturn } from "./returnTo"

function memory(): CartStorage & { raw: Map<string, string> } {
  const raw = new Map<string, string>()
  return {
    raw,
    getItem: (k) => raw.get(k) ?? null,
    setItem: (k, v) => void raw.set(k, v),
    removeItem: (k) => void raw.delete(k),
  } as CartStorage & { raw: Map<string, string> }
}

const entry = { itemName: "Hat", itemHref: "/shop/items/0xabc/1", returnTo: "/shop/cart", fromAccount: null }

describe("wallet return destination", () => {
  it("keeps a same-origin path through a stash and a take", () => {
    const s = memory()
    stashWalletReturn(s, entry, 1000)
    expect(takeWalletReturn(s, 2000)).toMatchObject({ returnTo: "/shop/cart", itemHref: "/shop/items/0xabc/1" })
    expect(s.raw.size).toBe(0)
  })

  it.each(["//evil.example", "/\\evil.example", "/\t/evil.example", "/\n/evil.example", "/shop\r/x", "https://evil.example", ""])(
    "refuses to stash %j as a destination",
    (path) => {
      const s = memory()
      stashWalletReturn(s, { ...entry, returnTo: path }, 1000)
      stashWalletReturn(s, { ...entry, itemHref: path }, 1000)
      expect(s.raw.size).toBe(0)
    },
  )

  it("drops a stored entry whose destination leaves the origin", () => {
    const s = memory()
    s.setItem("dcl-shop-wallet-return:v1", JSON.stringify({ ...entry, returnTo: "/\t/evil.example", at: 1000 }))
    expect(takeWalletReturn(s, 2000)).toBeNull()
    expect(s.raw.size).toBe(0)
  })

  it("drops a stored entry whose destination is not a string", () => {
    const s = memory()
    s.setItem("dcl-shop-wallet-return:v1", JSON.stringify({ ...entry, returnTo: 42, at: 1000 }))
    expect(takeWalletReturn(s, 2000)).toBeNull()
  })
})
