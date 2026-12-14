// The in-world Shop's purchases, through the web shell that holds the buyer's wallet (./shopProtocol):
// what the session can pay with, its Credits balance, and buying an item, the cart's items or a NAME. The
// HUD only asks: the shell reads the terms, shows the purchase dialog over the app, signs and settles, and
// tells the HUD how it went, so the balance and the listings are read again once something is bought,
// and what the cart bought leaves it. Each operation's outcome and the buyer's choice from its success
// dialog are acted on once per operation, however often its event or shop.status repeats them, and the
// items' handling never acts on a NAME's. Outside the shell (the UI-only mock, a credentialless embed)
// nothing can be bought here, and the page sends the buyer to the web Shop instead.
//
// A part of a cart's checkout paid with Credits and MANA together comes with a receipt instead of `cart`: it leaves the
// cart on a durable marker (InWorldCart.applyReceipt), and the shell is told once it did (shop.cartApplied), or once the
// buyer settled it by hand from the cart (shop.cartResolved), which a part past its window needs.

import { queryOptions, useQuery, useQueryClient } from '@tanstack/react-query'
import { useCallback, useEffect, useRef, useSyncExternalStore } from 'react'
import type { CatalogItem } from '@shop/discovery/lib/catalogItem'
import type { ManaWei } from '@shop/model/money'
import { inShell, onShellMessage, shellRequest } from '@explorer-core/lib/shell'
import { isShellError, ShellError } from '@explorer-core/lib/shellReply'
import {
  LEGACY_SHOP_BUSY_MESSAGE,
  isTerminal,
  parseOperationEvent,
  SHOP_BUSY,
  SHOP_EVENT,
  SHOP_METHODS,
  SHOP_NAME_JOURNAL_DAMAGED,
  SHOP_PROTOCOL,
  UINT,
  type ShopBuyNameRequest,
  type ShopBuyRequest,
  type ShopCapabilities,
  type ShopCartReceipt,
  type ShopItemOperation,
  type ShopLine,
  type ShopNamesMode,
  type ShopNameOperation,
  type ShopOperation
} from './shopProtocol'
import { CREDITS_EVENT, CREDITS_METHODS, CREDITS_PROTOCOL, isCreditsEvent, parseCreditsCapabilities } from './creditsProtocol'
import { followedByHud } from './scenePurchase'
import { readBalance, readManaBalance } from './balance'
import { inWorldCart } from './cartStore'
import type { CheckoutSnapshot, ReconcileEdit, ReconcileStart } from '@shop/cart/inWorld'
import type { PressedWith } from './ui/pressedWith'

/** Keep terminal evidence if an older status snapshot arrives after an event. */
export class ObservedNamePurchases {
  private buyers = new Map<string, Map<string, ShopNameOperation>>()
  /** Per buyer and NAME, the ended checkout the latest fresh journal read showed allowed on the web. */
  private retries = new Map<string, string>()

  noteRetries(buyer: string, ops: ShopNameOperation[]): void {
    for (const key of [...this.retries.keys()]) if (key.startsWith(`${buyer}:`)) this.retries.delete(key)
    for (const op of ops) if (op.retry === 'web' && !isTerminal(op.state)) this.retries.set(`${buyer}:${op.name.toLowerCase()}`, op.operation)
  }

  retryFor(buyer: string | null, label: string): string | undefined {
    return buyer ? this.retries.get(`${buyer}:${label.toLowerCase()}`) : undefined
  }

  observe(op: ShopNameOperation): void {
    if (op.mode !== 'live' || !op.buyer) return
    const operations = this.buyers.get(op.buyer) ?? new Map<string, ShopNameOperation>()
    const previous = operations.get(op.operation)
    if (!previous || !isTerminal(previous.state)) operations.set(op.operation, op)
    this.buyers.set(op.buyer, operations)
  }

  forBuyer(buyer: string | null) {
    return buyer ? this.buyers.get(buyer)?.values() ?? [] : []
  }
}

/**
 * A fresh, buyer-scoped receipt of a durable journal read. A v1 shop.status list from a shell
 * predating the journal cannot answer whether another tab handed a NAME to the wallet.
 */
export async function nameFallbackStatus(buyer: string | null, label: string, known: ObservedNamePurchases): Promise<'clear' | 'retry' | 'held' | 'unreadable' | 'registered' | 'damaged'> {
  try {
    const reply = await shellRequest<{ v: number; buyer: string | null; operations: unknown[] }>(SHOP_METHODS.nameStatus, {})
    if (reply?.v !== SHOP_PROTOCOL || reply.buyer !== buyer || !Array.isArray(reply.operations)) return 'unreadable'
    const present = new Set<string>()
    const journal: ShopNameOperation[] = []
    for (const raw of reply.operations) {
      if (raw === null || typeof raw !== 'object') return 'unreadable'
      const op = parseOperationEvent({ ...raw, type: SHOP_EVENT })
      if (!op || op.buyer !== buyer || !op.name || op.mode !== 'live') return 'unreadable'
      if (!buyer || present.has(op.operation)) return 'unreadable'
      journal.push(op)
      present.add(op.operation)
    }
    for (const op of journal) known.observe(op)
    if (buyer) known.noteRetries(buyer, journal)
    // An ended checkout holds only its NAME, and not even that once the buyer allowed buying it on the web.
    const holdsLabel = (op: ShopNameOperation) => op.hold !== 'label' || (op.name.toLowerCase() === label.toLowerCase() && op.retry !== 'web')
    const active = journal.some(op => !isTerminal(op.state) && holdsLabel(op))
    let registered = false
    for (const op of known.forBuyer(buyer)) {
      if (!isTerminal(op.state) && !present.has(op.operation)) return 'unreadable'
      if (op.state === 'succeeded' && op.name.toLowerCase() === label.toLowerCase()) registered = true
    }
    if (active) return 'held'
    if (registered) return 'registered'
    // Clear for the web, with an ended checkout of this NAME still followed in the Explorer.
    return known.retryFor(buyer, label) ? 'retry' : 'clear'
  } catch (e) {
    return isShellError(e, SHOP_NAME_JOURNAL_DAMAGED) ? 'damaged' : 'unreadable'
  }
}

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
  /** The Credits alone, so the header's Credits never wait on the chain. */
  balance: (buyer: string | null) =>
    queryOptions({
      queryKey: ['shop', 'credits', buyer] as const,
      queryFn: readBalance,
      staleTime: 30_000,
      enabled: inShell && buyer != null
    }),
  /**
   * The MANA the buyer holds, as the header shows it beside the Credits: its own read, from the chain, with no Credits
   * read, so neither waits on nor fails with the other. Under the Credits' key, so whatever reads the Credits again (a
   * purchase, a pack's Credits granted) reads it again too.
   */
  mana: (buyer: string | null) =>
    queryOptions({
      queryKey: ['shop', 'credits', buyer, 'mana'] as const,
      queryFn: readManaBalance,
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
 * The MANA the buyer holds on the chain the Shop settles on, in wei, read for a self-custody wallet (purchaseQueries'
 * `mana`); undefined where the shell names none (another wallet, a read that failed), until it answers, and for a
 * balance under MIN_SHOWN_MANA_WEI, so the header shows it only while the buyer holds some.
 */
export function useManaBalance(buyer: string | null): ManaWei | undefined {
  return shownMana(useQuery(purchaseQueries.mana(buyer)).data?.mana)
}

/**
 * Whether the header's read named MANA above zero for the buyer (any amount, dust under the shown hundredth too): what a
 * managed account is shown MANA on (capabilities' `manaWhenHeld`), as the shell's purchase dialog offers it on any MANA.
 */
export function useManaHeld(buyer: string | null): boolean {
  const sent = useQuery(purchaseQueries.mana(buyer)).data?.mana
  return typeof sent === 'string' && UINT.test(sent) && BigInt(sent) > 0n
}

/** The buyer's Ethereum MANA as the header takes it: whether it was read at all, and what of it is shown. */
export interface EthereumManaBalance {
  /** The shell named a balance (a self-custody wallet's, read in time): none for a managed wallet or a failed read. */
  read: boolean
  /** That balance in wei, as the header shows it: undefined under MIN_SHOWN_MANA_WEI (zero included) or unread. */
  mana: ManaWei | undefined
}

/** The MANA the buyer holds on Ethereum, read for a self-custody wallet (purchaseQueries' `mana`, EthereumManaBalance). */
export function useEthereumManaBalance(buyer: string | null): EthereumManaBalance {
  const sent = useQuery(purchaseQueries.mana(buyer)).data?.ethereumMana
  return { read: typeof sent === 'string' && UINT.test(sent), mana: shownMana(sent) }
}

/** A balance the shell sent, as the header shows it: wei, or undefined when malformed or under MIN_SHOWN_MANA_WEI. */
function shownMana(mana: unknown): ManaWei | undefined {
  if (typeof mana !== 'string' || !UINT.test(mana)) return undefined
  const wei = BigInt(mana)
  return wei >= MIN_SHOWN_MANA_WEI ? (wei as ManaWei) : undefined
}

export interface ShopPurchase {
  /** Whether purchases run here (in the web shell). */
  available: boolean
  /** Opens the shell's purchase dialog for `item`; `input` is how BUY was pressed. */
  buy(item: CatalogItem, input?: PressedWith): Promise<ShopOpening>
  /**
   * Opens the shell's purchase dialog for the cart as CHECKOUT read it (InWorldCart.checkoutSnapshot): its lines, at its stamp.
   * A guest's cart has no stamp (`{ lines }`): the shell's dialog asks them to sign in, and nothing is bought from a cart without
   * one, so their CHECKOUT after signing in reads their own cart again.
   */
  checkout(cart: CheckoutSnapshot | { lines: ShopLine[] }, input?: PressedWith): Promise<ShopOpening>
  /** Opens it for several items bought together, not from the cart (an outfit's BUY). */
  buyAll(lines: ShopLine[], input?: PressedWith): Promise<ShopOpening>
  /** Opens the shell's BUY NAME dialog for `name`, in the mode the shell's capabilities said (`unavailable` from a shell that predates NAMEs). */
  /**
   * A live NAME's options: `operation`, reopen that existing operation by its ID; `claim`, this CLAIM NAME's ID, which a
   * Credits pick in the review carries back; `onAnswer`, the shell's answer, when one comes.
   */
  buyName(name: string, mode: ShopNamesMode, input?: PressedWith, live?: ShopLiveNameOptions): Promise<ShopOpening>
}

/**
 * How asking the shell to open a purchase went: `opened`; `busy`, another purchase being open or still opening
 * (its dialog is what the buyer sees, so the page sends them nowhere else); `unavailable`, the shell refused
 * otherwise or didn't answer, for the page to offer the web Shop instead.
 */
/** `credits`: a mainnet NAME's review went straight to Credits (no MANA that pays it): buy it with Credits. */
export type ShopOpening = 'opened' | 'busy' | 'unavailable' | 'credits'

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

export interface ShopLiveNameOptions {
  operation?: string
  claim?: string
  onAnswer?: (answer: ShopOperation) => void
}

/** What the page does as a NAME's purchase ends. */
export interface ShopNameActions {
  observed?: ObservedNamePurchases
  /** A simulated NAME's PREVIEW ON AVATAR, by `buyer`: show it over the avatar here, saving nothing. */
  onPreviewName?(name: string, buyer: string | null): void
  /** A mainnet NAME's review `buyer` ended for Credits, for the page's CLAIM NAME `claim`: buy that NAME with Credits. */
  onCreditsName?(name: string, buyer: string | null, claim: string | undefined): void
}

/**
 * What a purchase from the cart bought leaves its buyer's cart (each operation is the part of the cart one
 * transaction bought), once per operation however often it is heard.
 */
function leaveCart(op: ShopItemOperation): void {
  if (op.cartReceipt) return receive(op.cartReceipt)
  if (op.state === 'succeeded' && op.cart && op.buyer) void inWorldCart.applyPurchase(op.buyer, op.operation, op.items)
}

/** The parts the buyer settles by hand from the cart (`reconcile`), by operation, while this page is up. */
const toReconcile = new Map<string, ShopCartReceipt>()
const reconcileListeners = new Set<() => void>()
let reconcileSnapshot: readonly ShopCartReceipt[] = []
const publishReconcile = (): void => {
  reconcileSnapshot = [...toReconcile.values()]
  reconcileListeners.forEach((listener) => listener())
}
const reconciled = (operation: string): void => {
  if (toReconcile.delete(operation)) publishReconcile()
}
/** Parts being taken now: a second delivery of one meanwhile waits for the next. */
const receiving = new Set<string>()
/** Parts the shell said it acknowledged (`acked`): final for this page, whatever an earlier delivery still being taken says. */
const acknowledged = new Set<string>()

const acknowledge = (method: typeof SHOP_METHODS.cartApplied | typeof SHOP_METHODS.cartResolved, operation: string): Promise<void> =>
  shellRequest(method, { v: SHOP_PROTOCOL, operation }).then(
    () => {},
    (e: unknown) => console.warn(`[shop] the shell didn't take ${method} for ${operation}`, e)
  )

/**
 * A part's receipt, as delivered: acknowledged by the shell already, nothing to do (and nothing to settle by hand any more);
 * else taken out of the cart once (InWorldCart.applyReceipt) and the shell told, or kept for the buyer to settle by hand.
 * Nothing is acknowledged that storage didn't keep: a part left `unread` or `unkept` is taken again at its next delivery.
 */
function receive(receipt: ShopCartReceipt): void {
  if (receipt.acked) {
    acknowledged.add(receipt.operation)
    return reconciled(receipt.operation)
  }
  if (acknowledged.has(receipt.operation) || receiving.has(receipt.operation)) return
  receiving.add(receipt.operation)
  void inWorldCart
    .applyReceipt(receipt, { stillWanted: () => !acknowledged.has(receipt.operation) })
    .then(async (outcome) => {
      if (outcome === 'applied' || outcome === 'already' || outcome === 'resolved') {
        reconciled(receipt.operation)
        // The shell may have acknowledged it meanwhile: nothing more to tell it.
        if (acknowledged.has(receipt.operation)) return
        await acknowledge(outcome === 'resolved' ? SHOP_METHODS.cartResolved : SHOP_METHODS.cartApplied, receipt.operation)
      } else if (outcome === 'reconcile' && !acknowledged.has(receipt.operation) && !toReconcile.has(receipt.operation)) {
        toReconcile.set(receipt.operation, receipt)
        publishReconcile()
      }
    })
    .catch((e: unknown) => console.warn('[shop] a cart receipt could not be taken', e))
    .finally(() => receiving.delete(receipt.operation))
}

/** The parts of `buyer`'s mixed checkouts to settle by hand from the cart: bought, and not taken out of it on their own. */
export function useCartReconciliations(buyer: string | null): readonly ShopCartReceipt[] {
  const all = useSyncExternalStore(
    (listener) => {
      reconcileListeners.add(listener)
      return () => reconcileListeners.delete(listener)
    },
    () => reconcileSnapshot
  )
  return buyer == null ? [] : all.filter((r) => r.buyer === buyer.toLowerCase())
}

/**
 * Before the buyer changes the cart from a part's reconciliation: `ready` to edit; `applied` or `resolved`, the part is
 * settled already (the row goes, and the shell is told); anything else, nothing may change yet (ReconcileStart).
 */
export async function beginCartReconcile(receipt: ShopCartReceipt): Promise<ReconcileStart> {
  const start = await inWorldCart.beginReconcile(receipt, wanted(receipt))
  await settledBy(receipt, start)
  return start
}

/** Asked again holding the cart's lock: the shell's acknowledgement of the part, heard meanwhile, ends any action on it. */
const wanted = (receipt: ShopCartReceipt) => ({ stillWanted: () => !acknowledged.has(receipt.operation) })

/**
 * What an action on a part's row came to, said where it ends the row: settled already (`applied`, `already`, `resolved`:
 * the shell is told, unless it acknowledged the part meanwhile) or acknowledged meanwhile (`superseded`).
 */
async function settledBy(receipt: ShopCartReceipt, result: string): Promise<void> {
  if (result === 'superseded') return reconciled(receipt.operation)
  if (result !== 'applied' && result !== 'already' && result !== 'resolved') return
  reconciled(receipt.operation)
  if (acknowledged.has(receipt.operation)) return
  await acknowledge(result === 'resolved' ? SHOP_METHODS.cartResolved : SHOP_METHODS.cartApplied, receipt.operation)
}

/**
 * A change of one of a part's items from its reconciliation row, made against the cart as storage holds it now
 * (InWorldCart.reconcileEdit): `applied` or `resolved`, the part is settled already, and the row goes.
 */
export async function editCartReconcile(receipt: ShopCartReceipt, item: { contract: string; itemId: string }, quantity: number): Promise<ReconcileEdit> {
  const edit = await inWorldCart.reconcileEdit(receipt, item, quantity, wanted(receipt))
  await settledBy(receipt, edit)
  return edit
}

/**
 * The buyer confirmed the cart holds `confirmed` of a part's items: settled by hand once storage holds exactly that, and the
 * shell told. False when it stays open (the cart changed, or a change is still waiting for storage, or it couldn't be kept).
 */
export async function confirmCartReconcile(receipt: ShopCartReceipt, confirmed: readonly ShopLine[]): Promise<boolean> {
  const outcome = await inWorldCart.resolveReceipt(receipt, confirmed, wanted(receipt))
  await settledBy(receipt, outcome)
  return outcome === 'resolved' || outcome === 'already' || outcome === 'superseded'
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
        nameActions.current.observed?.observe(op)
        // A NAME's: no items left the cart or the listings, and a simulation spent nothing.
        if (op.mode === 'live' && op.state === 'succeeded' && once(`${op.operation}:succeeded`)) {
          void queryClient.invalidateQueries({ queryKey: ['shop', 'names', 'availability', 1, op.name.toLowerCase()] })
          // Its MANA (or Credits) left the buyer's balance.
          void queryClient.invalidateQueries({ queryKey: ['shop', 'credits'] })
        }
        if (op.mode === 'simulation' && op.next === 'previewName' && once(`${op.operation}:previewName`)) nameActions.current.onPreviewName?.(op.name, op.buyer)
        // Not deduplicated here: the page takes a Credits pick once, for the review it belongs to, whoever else sends one.
        if (op.mode === 'live' && op.next === 'credits') nameActions.current.onCreditsName?.(op.name, op.buyer, op.claim)
        return
      }
      // Bought: the balance and the listings' supply changed. Once, as the purchase succeeds.
      if (op.state === 'succeeded' && once(`${op.operation}:succeeded`)) {
        void queryClient.invalidateQueries({ queryKey: ['shop', 'credits'] })
        void queryClient.invalidateQueries({ queryKey: ['shop', 'catalogue'] })
        void queryClient.invalidateQueries({ queryKey: ['shop', 'home'] })
      }
      leaveCart(op)
      // A purchase a HUD surface opened (the passport's BUY) goes where that surface sends it.
      if (op.next === 'backpack' && !followedByHud(op.operation, op.parts) && once(`${op.operation}:backpack`)) toBackpack.current()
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
          else nameActions.current.observed?.observe(parsed)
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
  const request = useCallback(async (items: ShopLine[], cart: boolean, input?: PressedWith, stamp?: string): Promise<ShopOpening> => {
    if (!inShell || items.length === 0) return 'unavailable'
    const capabilities = queryClient.getQueryData(purchaseQueries.capabilities().queryKey)
    // Receipts are said to take only to a shell that delivers them: an older one refuses a field it doesn't know.
    // And only from a page whose cart lock holds across tabs (Web Locks): receipts are taken under it alone.
    const receipts = cart && capabilities?.cartReceipts === true && inWorldCart.crossTab()
    // The cart's stamp, likewise, only to a shell that buys a cart at it.
    const cartStamp = cart && stamp !== undefined && capabilities?.cartStamp === true ? stamp : undefined
    const request: ShopBuyRequest = {
      v: SHOP_PROTOCOL,
      items,
      method: 'credits',
      ...(cart ? { cart: true as const } : {}),
      ...(receipts ? { receipts: true as const } : {}),
      ...(cartStamp !== undefined ? { cartStamp } : {}),
      ...(input ? { input } : {})
    }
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
  const checkout = useCallback(
    (cart: CheckoutSnapshot | { lines: ShopLine[] }, input?: PressedWith): Promise<ShopOpening> => request(cart.lines, true, input, 'stamp' in cart ? cart.stamp : undefined),
    [request]
  )
  const buyAll = useCallback((lines: ShopLine[], input?: PressedWith): Promise<ShopOpening> => request(lines, false, input), [request])
  const buyName = useCallback(async (name: string, mode: ShopNamesMode, input?: PressedWith, live: ShopLiveNameOptions = {}): Promise<ShopOpening> => {
    if (!inShell) return 'unavailable'
    const { operation, claim, onAnswer } = live
    const request: ShopBuyNameRequest = {
      v: SHOP_PROTOCOL, name,
      ...(mode === 'live' ? { method: 'mana', mode, ...(operation ? { operation } : claim ? { claim } : {}) } as const : { method: 'credits', mode } as const),
      ...(input ? { input } : {})
    }
    try {
      const answer = versioned(await shellRequest<ShopOperation>(SHOP_METHODS.buyName, request, BUY_TIMEOUT_MS))
      if (answer) onAnswer?.(answer)
      // Credits only from a well-formed answer, as an event would be: this NAME's live review, ended for Credits. The caller
      // checks its buyer.
      const parsed = answer ? parseOperationEvent({ ...answer, type: SHOP_EVENT }) : null
      const credits = parsed?.name !== undefined && parsed.mode === 'live' && parsed.state === 'cancelled' && parsed.next === 'credits' &&
        parsed.name.toLowerCase() === name.toLowerCase()
      return credits ? 'credits' : 'opened'
    } catch (e) {
      return failedOpening(e, 'NAME purchase', queryClient.getQueryData(purchaseQueries.capabilities().queryKey))
    }
  }, [queryClient])
  return { available: inShell, buy, checkout, buyAll, buyName }
}
