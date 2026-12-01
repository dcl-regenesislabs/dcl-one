// The in-world Shop's purchases, through the web shell that holds the buyer's wallet (./shopProtocol):
// what the session can pay with, its Credits balance, and buying an item, the cart's items or a NAME. The
// HUD only asks: the shell reads the terms, shows the purchase dialog over the app, signs and settles, and
// tells the HUD how it went, so the balance and the listings are read again once something is bought,
// and what the cart bought leaves it. Each operation's outcome and the buyer's choice from its success
// dialog are acted on once per operation, however often its event or shop.status repeats them, and the
// items' handling never acts on a NAME's. Outside the shell (the UI-only mock, a credentialless embed)
// nothing can be bought here, and the page sends the buyer to the web Shop instead.

import { queryOptions, useQuery, useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useRef } from 'react'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import type { ManaWei } from '@shop/model/money'
import { inShell, onShellMessage, shellRequest } from '@explorer-core/lib/shell'
import { isShellError, ShellError } from '@explorer-core/lib/shellReply'
import {
  LEGACY_SHOP_BUSY_MESSAGE,
  parseOperationEvent,
  SHOP_BUSY,
  SHOP_EVENT,
  SHOP_METHODS,
  SHOP_PROTOCOL,
  UINT,
  type ShopBuyNameRequest,
  type ShopBuyRequest,
  type ShopCapabilities,
  type ShopItemOperation,
  type ShopLine,
  type ShopNamesMode,
  type ShopOperation
} from './shopProtocol'
import { CREDITS_EVENT, CREDITS_METHODS, CREDITS_PROTOCOL, isCreditsEvent, parseCreditsCapabilities } from './creditsProtocol'
import { readBalance } from './balance'
import { inWorldCart } from './cartStore'
import type { PressedWith } from './ui/pressedWith'

/** The shell loads its purchase code on the first shop request; give BUY that long too. */
const BUY_TIMEOUT_MS = 30_000

/** A shell answer in this protocol's version; another version's is no answer this HUD can read. */
function versioned<T extends { v: number } | null>(answer: T): T {
  if (answer != null && answer.v !== SHOP_PROTOCOL) throw new Error(`the shell answered shop protocol ${String(answer.v)}`)
  return answer
}

export const purchaseQueries = {
  capabilities: () =>
    queryOptions({
      queryKey: ['shop', 'purchase', 'capabilities'] as const,
      queryFn: () => shellRequest<ShopCapabilities>(SHOP_METHODS.capabilities).then(versioned),
      staleTime: 30_000,
      enabled: inShell
    }),
  balance: (buyer: string | null) =>
    queryOptions({
      queryKey: ['shop', 'credits', buyer] as const,
      queryFn: readBalance,
      staleTime: 30_000,
      enabled: inShell && buyer != null
    }),
  /** Whether the shell opens its own Buy Credits dialog for this login. Under the purchase key: asked again with the login. */
  buyCredits: () =>
    queryOptions({
      queryKey: ['shop', 'purchase', 'buyCredits'] as const,
      queryFn: () => shellRequest(CREDITS_METHODS.capabilities).then((answer) => parseCreditsCapabilities(answer).available),
      staleTime: 30_000,
      enabled: inShell
    })
}

/** Opens the shell's Buy Credits dialog, where this login can buy there; undefined where it can't. */
export function useBuyCredits(): ((input?: PressedWith) => void) | undefined {
  const available = useQuery(purchaseQueries.buyCredits()).data === true
  const open = useCallback((input?: PressedWith) => {
    shellRequest(CREDITS_METHODS.open, { v: CREDITS_PROTOCOL, ...(input ? { input } : {}) }, BUY_TIMEOUT_MS).catch((e: unknown) => console.warn('[shop] Buy Credits could not open', e))
  }, [])
  return available ? open : undefined
}

/** The buyer's whole Credits, or undefined until known (signed out: never). */
export function useCreditsBalance(buyer: string | null): number | undefined {
  return useQuery(purchaseQueries.balance(buyer)).data?.credits
}

/** The least MANA the Shop's header shows: a balance under a hundredth of a MANA reads as none. */
export const MIN_SHOWN_MANA_WEI = 10n ** 16n

/**
 * The MANA the buyer holds, in wei, read with the Credits balance; undefined where the shell names none (a buyer
 * not shown MANA, a read that failed) and for a balance under MIN_SHOWN_MANA_WEI.
 */
export function useManaBalance(buyer: string | null): ManaWei | undefined {
  const mana = useQuery(purchaseQueries.balance(buyer)).data?.mana
  if (typeof mana !== 'string' || !UINT.test(mana)) return undefined
  const wei = BigInt(mana)
  return wei >= MIN_SHOWN_MANA_WEI ? (wei as ManaWei) : undefined
}

export interface ShopPurchase {
  /** Whether purchases run here (in the web shell). */
  available: boolean
  /** Opens the shell's purchase dialog for `item`; `input` is how BUY was pressed. */
  buy(item: CatalogItem, input?: PressedWith): Promise<ShopOpening>
  /** Opens the shell's purchase dialog for the cart's lines (CHECKOUT). */
  checkout(lines: ShopLine[], input?: PressedWith): Promise<ShopOpening>
  /** Opens it for several items bought together, not from the cart (an outfit's BUY). */
  buyAll(lines: ShopLine[], input?: PressedWith): Promise<ShopOpening>
  /** Opens the shell's BUY NAME dialog for `name`, in the mode the shell's capabilities said (`unavailable` from a shell that predates NAMEs). */
  buyName(name: string, mode: ShopNamesMode, input?: PressedWith): Promise<ShopOpening>
}

/**
 * How asking the shell to open a purchase went: `opened`; `busy`, another purchase being open or still opening
 * (its dialog is what the buyer sees, so the page sends them nowhere else); `unavailable`, the shell refused
 * otherwise or didn't answer, for the page to offer the web Shop instead.
 */
export type ShopOpening = 'opened' | 'busy' | 'unavailable'

/**
 * What a request to open a purchase that failed with `e` came to: busy by SHOP_BUSY's code, or, from a shell from
 * before codes (its capabilities don't say `codedErrors`, or aren't known), by LEGACY_SHOP_BUSY_MESSAGE's exact words.
 */
function failedOpening(e: unknown, what: string, capabilities: ShopCapabilities | undefined): ShopOpening {
  const legacyBusy = capabilities?.codedErrors !== true && e instanceof Error && !(e instanceof ShellError) && e.message === LEGACY_SHOP_BUSY_MESSAGE
  if (isShellError(e, SHOP_BUSY) || legacyBusy) return 'busy'
  console.warn(`[shop] the ${what} could not open`, e)
  return 'unavailable'
}

/** What the page does as a NAME's purchase ends. */
export interface ShopNameActions {
  /** A simulated NAME's PREVIEW ON AVATAR, by `buyer`: show it over the avatar here, saving nothing. */
  onPreviewName?(name: string, buyer: string | null): void
}

/**
 * What a purchase from the cart bought leaves its buyer's cart (each operation is the part of the cart one
 * transaction bought), once per operation however often it is heard.
 */
function leaveCart(op: ShopItemOperation): void {
  if (op.state === 'succeeded' && op.cart && op.buyer) void inWorldCart.applyPurchase(op.buyer, op.operation, op.items)
}

/** What an operation has come to that the page acts on, each once per operation: it succeeded, and the choice from its success dialog. */
function outcomes(op: ShopOperation): string[] {
  return [...(op.state === 'succeeded' ? [`${op.operation}:succeeded`] : []), ...(op.next ? [`${op.operation}:${op.next}`] : [])]
}

/**
 * Buying through the shell; `onBackpack` runs when the buyer leaves an item's success dialog for the
 * Backpack, and `names` says what to do as a NAME's purchase ends.
 */
export function useShopPurchase(onBackpack: () => void, names: ShopNameActions = {}): ShopPurchase {
  const queryClient = useQueryClient()
  const toBackpack = useRef(onBackpack)
  toBackpack.current = onBackpack
  const nameActions = useRef(names)
  nameActions.current = names
  useEffect(() => {
    if (!inShell) return
    /** Each operation's outcomes already acted on (or already past when the app came up). */
    const done = new Set<string>()
    const once = (key: string): boolean => {
      if (done.has(key)) return false
      done.add(key)
      return true
    }
    const act = (op: ShopOperation): void => {
      if (op.name !== undefined) {
        // A NAME's: no items left the cart or the listings, and a simulation spent nothing.
        if (op.mode === 'simulation' && op.next === 'previewName' && once(`${op.operation}:previewName`)) nameActions.current.onPreviewName?.(op.name, op.buyer)
        return
      }
      // Bought: the balance and the listings' supply changed. Once, as the purchase succeeds.
      if (op.state === 'succeeded' && once(`${op.operation}:succeeded`)) {
        void queryClient.invalidateQueries({ queryKey: ['shop', 'credits'] })
        void queryClient.invalidateQueries({ queryKey: ['shop', 'catalogue'] })
        void queryClient.invalidateQueries({ queryKey: ['shop', 'home'] })
      }
      leaveCart(op)
      if (op.next === 'backpack' && once(`${op.operation}:backpack`)) toBackpack.current()
    }
    // A reloaded app picks up where the shell is: what its operations came to before is past (a purchase
    // still settling reports to it as it ends), and what its cart's purchases bought while the app wasn't
    // listening leaves the cart.
    shellRequest<ShopOperation[]>(SHOP_METHODS.status, {})
      .then((list) => {
        if (!Array.isArray(list)) return
        for (const op of list) {
          const parsed = op != null && typeof op === 'object' ? parseOperationEvent({ ...op, type: SHOP_EVENT }) : null
          if (!parsed) continue
          for (const key of outcomes(parsed)) done.add(key)
          if (parsed.name === undefined) leaveCart(parsed)
        }
      })
      .catch(() => {})
    const stopOperations = onShellMessage(SHOP_EVENT, (message) => {
      const event = parseOperationEvent(message)
      if (event) act(event)
    })
    // A pack order's Credits were granted: the balance changed.
    const stopCredits = onShellMessage(CREDITS_EVENT, (message) => {
      if (isCreditsEvent(message)) void queryClient.invalidateQueries({ queryKey: ['shop', 'credits'] })
    })
    return () => {
      stopOperations()
      stopCredits()
    }
  }, [queryClient])
  const request = useCallback(async (items: ShopLine[], cart: boolean, input?: PressedWith): Promise<ShopOpening> => {
    if (!inShell || items.length === 0) return 'unavailable'
    const request: ShopBuyRequest = { v: SHOP_PROTOCOL, items, method: 'credits', ...(cart ? { cart: true as const } : {}), ...(input ? { input } : {}) }
    try {
      versioned(await shellRequest<ShopOperation>(SHOP_METHODS.buy, request, BUY_TIMEOUT_MS))
      return 'opened'
    } catch (e) {
      return failedOpening(e, 'purchase', queryClient.getQueryData(purchaseQueries.capabilities().queryKey))
    }
  }, [queryClient])
  const buy = useCallback(
    (item: CatalogItem, input?: PressedWith): Promise<ShopOpening> =>
      item.itemId == null ? Promise.resolve('unavailable') : request([{ contract: item.contractAddress.toLowerCase(), itemId: String(item.itemId), quantity: 1 }], false, input),
    [request]
  )
  const checkout = useCallback((lines: ShopLine[], input?: PressedWith): Promise<ShopOpening> => request(lines, true, input), [request])
  const buyAll = useCallback((lines: ShopLine[], input?: PressedWith): Promise<ShopOpening> => request(lines, false, input), [request])
  const buyName = useCallback(async (name: string, mode: ShopNamesMode, input?: PressedWith): Promise<ShopOpening> => {
    if (!inShell) return 'unavailable'
    const request: ShopBuyNameRequest = { v: SHOP_PROTOCOL, name, method: 'credits', mode, ...(input ? { input } : {}) }
    try {
      versioned(await shellRequest<ShopOperation>(SHOP_METHODS.buyName, request, BUY_TIMEOUT_MS))
      return 'opened'
    } catch (e) {
      return failedOpening(e, 'NAME purchase', queryClient.getQueryData(purchaseQueries.capabilities().queryKey))
    }
  }, [queryClient])
  return { available: inShell, buy, checkout, buyAll, buyName }
}
