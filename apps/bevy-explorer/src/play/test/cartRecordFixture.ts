// The HUD's in-world cart record (library/shop/cart/inWorld.ts) as the shell reads it from the origin's storage: what a cart
// CHECKOUT would send its stamp from, and the HUD's own writes (taking a bought part out, the buyer's edits) that change it.

import { readCartStamp } from '@shop/cart/inWorld'
import type { ShopLine } from '@dcl/one-ui/apps/shop/shopProtocol'

const keyOf = (buyer: string): string => `dcl-inworld-shop:cart:v2:${buyer.toLowerCase()}`
let stamps = 0
/** A fresh stamp, as a current page writes with every write of the record. */
export const freshStamp = (): string => `stamp-${String(++stamps).padStart(8, '0')}`

const sameLines = (a: readonly ShopLine[], b: readonly ShopLine[]): boolean =>
  a.length === b.length && a.every((l) => b.some((r) => r.contract.toLowerCase() === l.contract.toLowerCase() && r.itemId === l.itemId && r.quantity === l.quantity))

/** `buyer`'s cart holding exactly `lines`, written as a current page writes it (a fresh stamp); its stamp. */
export function writeCart(storage: Storage, buyer: string, lines: readonly ShopLine[], stamp: string = freshStamp()): string {
  storage.setItem(
    keyOf(buyer),
    JSON.stringify({
      v: 2,
      lines: lines.map((l) => ({ contract: l.contract.toLowerCase(), itemId: l.itemId, quantity: l.quantity, name: `Item ${l.itemId}`, rarity: 'epic', creator: '0x' + '0'.repeat(40), credits: 1, available: null, addedAt: 0 })),
      applied: [],
      adopted: [],
      stamp
    })
  )
  return stamp
}

/**
 * What a HUD reading `buyer`'s cart now sends with CHECKOUT for `lines`: the stamp of the record holding them, the record
 * written first where it doesn't hold exactly them (the buyer added them).
 */
export function cartStampFor(storage: Storage, buyer: string, lines: readonly ShopLine[]): string {
  const held = readCartStamp(storage, buyer)
  if (held && held !== 'unreadable' && held.stamp && sameLines(held.lines, lines)) return held.stamp
  return writeCart(storage, buyer, lines)
}

/** A write of the HUD's to `buyer`'s cart (a part taken out, an edit): the record written again, with a fresh stamp. */
export function touchCart(storage: Storage, buyer: string): void {
  const raw = storage.getItem(keyOf(buyer))
  if (raw === null) return
  storage.setItem(keyOf(buyer), JSON.stringify({ ...(JSON.parse(raw) as object), stamp: freshStamp() }))
}
